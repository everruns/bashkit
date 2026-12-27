//! base32 and basenc builtins - RFC 4648 encodings
//!
//! Decision: base32/base16 are a few lines each, so they are implemented here
//! rather than pulling in an encoding crate; base64 variants are encoded by the
//! `base64` crate. Decoding is our own for all of them, `base64` included: GNU
//! writes what it decoded before a bad character, a crate returns only an error.

use async_trait::async_trait;
use base64::Engine;

use super::{Builtin, Context};
use crate::error::Result;
use crate::interpreter::ExecResult;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const B32HEX: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Encoding {
    Base64,
    Base64Url,
    Base32,
    Base32Hex,
    Base16,
}

fn encode(enc: Encoding, data: &[u8]) -> String {
    match enc {
        Encoding::Base64 => base64::engine::general_purpose::STANDARD.encode(data),
        Encoding::Base64Url => base64::engine::general_purpose::URL_SAFE.encode(data),
        Encoding::Base32 => base32_encode(data, B32),
        Encoding::Base32Hex => base32_encode(data, B32HEX),
        Encoding::Base16 => data.iter().map(|b| format!("{b:02X}")).collect(),
    }
}

/// Decode `text` (blanks already removed). Returns the bytes and whether all
/// of it was valid: like GNU, everything before the bad spot is kept.
pub(super) fn decode(enc: Encoding, text: &[u8]) -> (Vec<u8>, bool) {
    let digit = |c: u8| match enc {
        Encoding::Base64 => B64.iter().position(|&a| a == c),
        Encoding::Base64Url => B64URL.iter().position(|&a| a == c),
        Encoding::Base32 => B32.iter().position(|&a| a == c.to_ascii_uppercase()),
        Encoding::Base32Hex => B32HEX.iter().position(|&a| a == c.to_ascii_uppercase()),
        Encoding::Base16 => (c as char).to_digit(16).map(|d| d as usize),
    };
    let mut values = [None::<u8>; 256];
    for c in 0..=u8::MAX {
        values[usize::from(c)] = digit(c).and_then(|v| u8::try_from(v).ok());
    }
    // Characters per group, bits per character, and how many characters a
    // padded last group may hold.
    let (group, bits, padded): (usize, usize, &[usize]) = match enc {
        Encoding::Base64 | Encoding::Base64Url => (4, 6, &[2, 3]),
        Encoding::Base32 | Encoding::Base32Hex => (8, 5, &[2, 4, 5, 7]),
        Encoding::Base16 => (2, 4, &[]),
    };
    let mut out = Vec::with_capacity(text.len() * bits / 8);
    for chunk in text.chunks(group) {
        let digits = chunk
            .iter()
            .map_while(|&c| values[usize::from(c)])
            .collect::<Vec<u8>>();
        let count = digits.len();
        let valid = chunk.len() == group
            && (count == group
                || (padded.contains(&count) && chunk[count..].iter().all(|&c| c == b'=')));
        // GNU base32 decodes a group cut short by the end of input not at
        // all; base64 decodes what is there.
        let keep = valid || chunk.len() == group || bits == 6;
        if keep {
            let word = digits
                .iter()
                .fold(0u64, |acc, &d| (acc << bits) | u64::from(d))
                << (64 - count * bits).min(63);
            out.extend_from_slice(&word.to_be_bytes()[..count * bits / 8]);
        }
        if !valid {
            return (out, false);
        }
    }
    (out, true)
}

/// [`decode`] as a command's result: the decoded prefix, then an error.
pub(super) fn decode_result(name: &str, enc: Encoding, text: &[u8]) -> ExecResult {
    let (bytes, valid) = decode(enc, text);
    let mut result = ExecResult::ok_bytes(bytes);
    if !valid {
        result.stderr = format!("{name}: invalid input\n").into();
        result.exit_code = 1;
    }
    result
}

fn base32_encode(data: &[u8], alphabet: &[u8; 32]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(5) * 8);
    for chunk in data.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..chunk.len()].copy_from_slice(chunk);
        let bits = buf.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
        let chars = (chunk.len() * 8).div_ceil(5);
        for i in 0..8 {
            if i < chars {
                let idx = (bits >> (35 - i * 5)) & 0x1f;
                out.push(alphabet[idx as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn wrap_lines(encoded: &str, wrap: usize) -> String {
    let mut out = String::with_capacity(encoded.len() + encoded.len() / wrap.max(1) + 1);
    if wrap == 0 {
        out.push_str(encoded);
    } else {
        for (i, chunk) in encoded.as_bytes().chunks(wrap).enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        }
    }
    if !encoded.is_empty() {
        out.push('\n');
    }
    out
}

async fn run(ctx: Context<'_>, name: &str, fixed: Option<Encoding>) -> Result<ExecResult> {
    let mut enc = fixed;
    let mut decode_mode = false;
    let mut ignore_garbage = false;
    let mut wrap = 76usize;
    let mut file: Option<&str> = None;
    let mut args = ctx.args.iter();
    let mut operands_only = false;
    while let Some(arg) = args.next() {
        let a = arg.as_str();
        match a {
            "--" if !operands_only => operands_only = true,
            _ if operands_only && file.is_none() => file = Some(a),
            _ if operands_only => {
                return Ok(ExecResult::err(
                    format!(
                        "{name}: extra operand '{a}'\nTry '{name} --help' for more information.\n"
                    ),
                    1,
                ));
            }
            "-d" | "--decode" => decode_mode = true,
            "-i" | "--ignore-garbage" => ignore_garbage = true,
            "-w" | "--wrap" => match args.next().and_then(|v| v.parse().ok()) {
                Some(w) => wrap = w,
                None => {
                    return Ok(ExecResult::err(format!("{name}: invalid wrap size\n"), 1));
                }
            },
            _ if a.starts_with("--wrap=") => match a[7..].parse() {
                Ok(w) => wrap = w,
                Err(_) => {
                    return Ok(ExecResult::err(format!("{name}: invalid wrap size\n"), 1));
                }
            },
            _ if a.starts_with("-w") && a.len() > 2 => match a[2..].parse() {
                Ok(w) => wrap = w,
                Err(_) => {
                    return Ok(ExecResult::err(format!("{name}: invalid wrap size\n"), 1));
                }
            },
            "--base64" if fixed.is_none() => enc = Some(Encoding::Base64),
            "--base64url" if fixed.is_none() => enc = Some(Encoding::Base64Url),
            "--base32" if fixed.is_none() => enc = Some(Encoding::Base32),
            "--base32hex" if fixed.is_none() => enc = Some(Encoding::Base32Hex),
            "--base16" if fixed.is_none() => enc = Some(Encoding::Base16),
            "-" => file = Some(a),
            _ if a.starts_with('-') => {
                return Ok(ExecResult::err(
                    format!("{name}: unrecognized option '{a}'\n"),
                    1,
                ));
            }
            _ => {
                if file.is_some() {
                    return Ok(ExecResult::err(
                        format!(
                            "{name}: extra operand '{a}'\nTry '{name} --help' for more information.\n"
                        ),
                        1,
                    ));
                }
                file = Some(a);
            }
        }
    }
    let Some(enc) = enc else {
        return Ok(ExecResult::err(
            format!("{name}: missing encoding type\nTry '{name} --help' for more information.\n"),
            1,
        ));
    };

    let input = match file {
        None | Some("-") => ctx.stdin_bytes().unwrap_or_default().to_vec(),
        Some(path) => {
            let resolved = super::resolve_path(ctx.cwd, path);
            match ctx.fs.read_file(&resolved).await {
                Ok(bytes) => bytes,
                Err(e) => {
                    // A directory opens; GNU fails at the read and names no file.
                    let reason = crate::error::io_error_reason(&e);
                    let msg = if reason == "Is a directory" {
                        format!("{name}: read error: {reason}\n")
                    } else {
                        format!("{name}: {path}: {reason}\n")
                    };
                    return Ok(ExecResult::err(msg, 1));
                }
            }
        }
    };

    if decode_mode {
        let alphabet_ok = |b: &u8| match enc {
            Encoding::Base16 => b.is_ascii_hexdigit(),
            Encoding::Base32 => B32.contains(&b.to_ascii_uppercase()) || *b == b'=',
            Encoding::Base32Hex => B32HEX.contains(&b.to_ascii_uppercase()) || *b == b'=',
            Encoding::Base64 => b.is_ascii_alphanumeric() || b"+/=".contains(b),
            Encoding::Base64Url => b.is_ascii_alphanumeric() || b"-_=".contains(b),
        };
        let cleaned: Vec<u8> = input
            .into_iter()
            .filter(|b| !b.is_ascii_whitespace() && (!ignore_garbage || alphabet_ok(b)))
            .collect();
        return Ok(decode_result(name, enc, &cleaned));
    }
    Ok(ExecResult::ok(wrap_lines(&encode(enc, &input), wrap)))
}

const BASE32_HELP: &str = "Usage: base32 [OPTION]... [FILE]\nBase32 encode or decode FILE, or standard input.\n\n  -d, --decode\tdecode data\n  -i, --ignore-garbage\twhen decoding, ignore non-alphabet characters\n  -w, --wrap=COLS\twrap encoded lines after COLS characters (default 76, 0 disables)\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n";

const BASENC_HELP: &str = "Usage: basenc [OPTION]... [FILE]\nbasenc encode or decode FILE, or standard input.\n\n  --base64\tsame as 'base64'\n  --base64url\tfile- and url-safe base64\n  --base32\tsame as 'base32'\n  --base32hex\textended hex alphabet base32\n  --base16\thex encoding\n  -d, --decode\tdecode data\n  -i, --ignore-garbage\twhen decoding, ignore non-alphabet characters\n  -w, --wrap=COLS\twrap encoded lines after COLS characters (default 76, 0 disables)\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n";

/// `base32` builtin - RFC 4648 base32 encode/decode.
pub struct Base32;

#[async_trait]
impl Builtin for Base32 {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) =
            super::check_help_version(ctx.args, BASE32_HELP, Some("base32 (bashkit) 0.1"))
        {
            return Ok(r);
        }
        run(ctx, "base32", Some(Encoding::Base32)).await
    }
}

/// `basenc` builtin - choose an RFC 4648 encoding by flag.
pub struct Basenc;

#[async_trait]
impl Builtin for Basenc {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) =
            super::check_help_version(ctx.args, BASENC_HELP, Some("basenc (bashkit) 0.1"))
        {
            return Ok(r);
        }
        run(ctx, "basenc", None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_rfc4648_vectors() {
        let cases = [
            ("", ""),
            ("f", "MY======"),
            ("fo", "MZXQ===="),
            ("foo", "MZXW6==="),
            ("foob", "MZXW6YQ="),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI======"),
        ];
        for (plain, enc) in cases {
            assert_eq!(base32_encode(plain.as_bytes(), B32), enc);
            assert_eq!(decode(Encoding::Base32, enc.as_bytes()).0, plain.as_bytes());
        }
        assert_eq!(base32_encode(b"foobar", B32HEX), "CPNMUOJ1E8======");
    }

    #[test]
    fn base32_rejects_bad_input() {
        assert!(!decode(Encoding::Base32, b"MY=====").1);
        assert!(!decode(Encoding::Base32, b"M1======").1);
        assert!(!decode(Encoding::Base32, b"MY==M===").1);
    }

    #[test]
    fn base16_round_trip() {
        assert_eq!(encode(Encoding::Base16, b"\x00\xffA"), "00FF41");
        assert_eq!(
            decode(Encoding::Base16, b"00ff41"),
            (b"\x00\xffA".to_vec(), true)
        );
        assert_eq!(decode(Encoding::Base16, b"0"), (Vec::new(), false));
    }
}

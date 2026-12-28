//! iconv builtin - character encoding conversion (virtual)
//!
//! Converts bytes between character encodings. Input and output are raw
//! bytes end to end: `-t latin1` writes Latin-1 bytes, `-t utf-16` writes
//! real UTF-16 code units. iconv is the step that turns non-UTF-8 files into
//! text the other builtins can read (L-STREAM-001), so it must never go
//! through a lossy UTF-8 string.
//!
//! Decisions:
//! - Conversion runs char by char (decode one char, encode it), so error
//!   positions are byte offsets in the input, like GNU iconv.
//! - On a hard error the converted prefix is still written to stdout and the
//!   exit status is 1 (GNU). With `-o FILE` nothing is written when
//!   conversion stops on an error, so a wrong `-f` guess never damages FILE,
//!   even when FILE is also the input. `-c` is the exception by request: it
//!   asks to drop what does not convert, so `-c -o FILE` writes the rest
//!   (that is how a damaged export is saved) and exits 1.
//! - `-s` suppresses nothing: glibc's `-s` keeps conversion errors on
//!   stderr, and bashkit iconv prints no other warnings.
//! - Empty suffixes (`UTF-8//`, `ASCII//,,`) are accepted, as glibc does.
//! - `-c` / `//IGNORE` drop invalid input and characters the target cannot
//!   hold, write the rest, and exit 1 (POSIX, GNU libiconv). glibc 2.39 exits
//!   0 when only unconvertible characters were dropped; we follow POSIX.
//! - `UTF-16` output starts with a BOM and is little-endian; `UTF-16LE` and
//!   `UTF-16BE` write no BOM. `UTF-16` input honours a BOM and defaults to
//!   little-endian without one (glibc on little-endian hosts).
//! - Output growth (up to 2x for UTF-16) is charged to the shared execution
//!   budget (TM-DOS-103 pattern used by `od`).
//!
//! Usage:
//!   iconv -f UTF-8 -t LATIN1 file.txt
//!   iconv -f LATIN1 -t UTF-8 -o file.txt file.txt
//!   echo "hello" | iconv -f UTF-8 -t ASCII//TRANSLIT
//!   iconv -l

use async_trait::async_trait;

use super::input_pieces::InputPieces;
use super::{Builtin, BuiltinHelper, Context, resolve_path};
use crate::error::Result;
use crate::interpreter::ExecResult;
use crate::limits::{BudgetedBytes, ExecutionBudget};

/// iconv builtin - character encoding conversion.
pub struct Iconv;

impl BuiltinHelper for Iconv {
    const NAME: &'static str = "iconv";
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Charset {
    Utf8,
    Ascii,
    Latin1,
    /// UTF-16 with BOM: BOM-detected on input, BOM + little-endian on output.
    Utf16,
    Utf16Le,
    Utf16Be,
    /// Any other WHATWG charset (cp1252, iso-8859-15, gbk, ...), via encoding_rs.
    #[cfg(feature = "iconv_charsets")]
    Other(&'static encoding_rs::Encoding),
}

/// Look up a charset name, ignoring case, `-` and `_`.
fn lookup_charset(name: &str) -> Option<Charset> {
    let key: String = name
        .chars()
        .filter(|c| !matches!(c, '-' | '_'))
        .collect::<String>()
        .to_ascii_lowercase();
    Some(match key.as_str() {
        "utf8" => Charset::Utf8,
        "ascii" | "usascii" | "ansix3.41968" | "646" => Charset::Ascii,
        "latin1" | "iso88591" | "iso885911987" | "l1" | "cp819" | "ibm819" => Charset::Latin1,
        "utf16" => Charset::Utf16,
        "utf16le" => Charset::Utf16Le,
        "utf16be" => Charset::Utf16Be,
        #[cfg(feature = "iconv_charsets")]
        _ => return charsets::lookup(name, &key),
        #[cfg(not(feature = "iconv_charsets"))]
        _ => return None,
    })
}

/// Code pages beyond the built-in set, from the WHATWG Encoding Standard
/// tables in `encoding_rs`.
///
/// Decisions:
/// - Built-in names win. WHATWG maps `latin1`, `iso-8859-1` and `ascii` to
///   windows-1252 (a browser rule); iconv users mean the real charsets, so
///   any windows-1252 label not spelled 1252 resolves to Latin-1 or ASCII.
/// - UTF-16 labels resolve to the built-in UTF-16 (encoding_rs cannot encode
///   UTF-16); the WHATWG `replacement` encoding is refused.
/// - Encoding never uses HTML numeric references: unmappable characters are
///   errors, or dropped under `-c`, like GNU.
/// - WHATWG tables are not glibc tables: windows-1252 decodes the five
///   unassigned bytes 0x81/0x8D/0x8F/0x90/0x9D to C1 controls instead of
///   failing (L-ICONV-001).
#[cfg(feature = "iconv_charsets")]
mod charsets {
    use super::Charset;
    use encoding_rs::Encoding;

    /// GNU/glibc spellings that are not WHATWG labels (key: lowercase,
    /// `-`/`_` removed).
    const ALIASES: &[(&str, &str)] = &[
        ("latin2", "iso-8859-2"),
        ("latin3", "iso-8859-3"),
        ("latin4", "iso-8859-4"),
        ("latin5", "windows-1254"),
        ("latin6", "iso-8859-10"),
        ("latin7", "iso-8859-13"),
        ("latin8", "iso-8859-14"),
        ("latin9", "iso-8859-15"),
        ("latin10", "iso-8859-16"),
        ("cyrillic", "iso-8859-5"),
        ("arabic", "iso-8859-6"),
        ("greek", "iso-8859-7"),
        ("hebrew", "iso-8859-8"),
        ("cp866", "ibm866"),
        ("cp874", "windows-874"),
        ("cp932", "shift_jis"),
        ("ms932", "shift_jis"),
        ("cp936", "gbk"),
        ("cp949", "euc-kr"),
        ("cp950", "big5"),
        ("eucjp", "euc-jp"),
        ("euckr", "euc-kr"),
        ("eucchinese", "gbk"),
        ("koi8r", "koi8-r"),
        ("koi8u", "koi8-u"),
        ("mac", "macintosh"),
        ("macroman", "macintosh"),
        ("maccyrillic", "x-mac-cyrillic"),
    ];

    pub(super) fn lookup(name: &str, key: &str) -> Option<Charset> {
        let encoding = Encoding::for_label(name.as_bytes()).or_else(|| {
            let (_, label) = ALIASES.iter().find(|(alias, _)| *alias == key)?;
            Encoding::for_label(label.as_bytes())
        })?;
        Some(
            if encoding == encoding_rs::WINDOWS_1252 && !key.contains("1252") {
                if key.contains("ascii") || key.contains("646") || key.contains("x3.4") {
                    Charset::Ascii
                } else {
                    Charset::Latin1
                }
            } else if encoding == encoding_rs::UTF_8 {
                Charset::Utf8
            } else if encoding == encoding_rs::UTF_16LE {
                Charset::Utf16Le
            } else if encoding == encoding_rs::UTF_16BE {
                Charset::Utf16Be
            } else if encoding == encoding_rs::REPLACEMENT {
                return None;
            } else {
                Charset::Other(encoding)
            },
        )
    }

    /// Canonical names listed by `iconv -l`.
    pub(super) const NAMES: &[&str] = &[
        "BIG5",
        "EUC-JP",
        "EUC-KR",
        "GB18030",
        "GBK",
        "IBM866",
        "ISO-2022-JP",
        "ISO-8859-2",
        "ISO-8859-3",
        "ISO-8859-4",
        "ISO-8859-5",
        "ISO-8859-6",
        "ISO-8859-7",
        "ISO-8859-8",
        "ISO-8859-8-I",
        "ISO-8859-10",
        "ISO-8859-13",
        "ISO-8859-14",
        "ISO-8859-15",
        "ISO-8859-16",
        "KOI8-R",
        "KOI8-U",
        "MACINTOSH",
        "SHIFT_JIS",
        "WINDOWS-874",
        "WINDOWS-1250",
        "WINDOWS-1251",
        "WINDOWS-1252",
        "WINDOWS-1253",
        "WINDOWS-1254",
        "WINDOWS-1255",
        "WINDOWS-1256",
        "WINDOWS-1257",
        "WINDOWS-1258",
        "X-MAC-CYRILLIC",
    ];
}

/// A parsed encoding argument like `ASCII//TRANSLIT//IGNORE`.
struct EncodingSpec {
    charset: Charset,
    translit: bool,
    ignore: bool,
}

/// Parse `NAME[//SUFFIX...]`. Suffixes may also be comma-separated
/// (`//TRANSLIT,IGNORE`), as glibc accepts.
fn parse_encoding_spec(spec: &str) -> Option<EncodingSpec> {
    let mut parts = spec.split("//");
    let charset = lookup_charset(parts.next()?)?;
    let mut out = EncodingSpec {
        charset,
        translit: false,
        ignore: false,
    };
    for part in parts {
        for suffix in part.split(',') {
            if suffix.eq_ignore_ascii_case("translit") {
                out.translit = true;
            } else if suffix.eq_ignore_ascii_case("ignore") {
                out.ignore = true;
            } else if !suffix.is_empty() {
                return None;
            }
        }
    }
    Some(out)
}

/// Closest ASCII spelling for a character, used by `//TRANSLIT`.
fn transliterate(ch: char) -> Option<&'static str> {
    Some(match ch {
        'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' => "i",
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => "c",
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'ð' | 'đ' | 'ď' => "d",
        'þ' => "th",
        'ł' | 'ľ' | 'ĺ' => "l",
        'ğ' => "g",
        'ş' | 'š' | 'ś' | 'ŝ' => "s",
        'ž' | 'ź' | 'ż' => "z",
        'ř' | 'ŕ' => "r",
        'ť' | 'ţ' => "t",
        'Á' | 'À' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
        'É' | 'È' | 'Ê' | 'Ë' | 'Ē' | 'Ė' | 'Ę' | 'Ě' => "E",
        'Í' | 'Ì' | 'Î' | 'Ï' | 'Ī' | 'Į' => "I",
        'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ő' => "O",
        'Ú' | 'Ù' | 'Û' | 'Ü' | 'Ū' | 'Ů' | 'Ű' | 'Ų' => "U",
        'Ý' | 'Ÿ' => "Y",
        'Ñ' | 'Ń' | 'Ň' => "N",
        'Ç' | 'Ć' | 'Č' => "C",
        'Æ' => "AE",
        'Œ' => "OE",
        'Ð' | 'Đ' | 'Ď' => "D",
        'Þ' => "TH",
        'Ł' | 'Ľ' | 'Ĺ' => "L",
        'Ğ' => "G",
        'Ş' | 'Š' | 'Ś' => "S",
        'Ž' | 'Ź' | 'Ż' => "Z",
        'Ř' | 'Ŕ' => "R",
        'Ť' | 'Ţ' => "T",
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{2032}' => "'",
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{2033}' => "\"",
        '\u{2013}' | '\u{2014}' | '\u{2212}' => "-",
        '\u{2026}' => "...",
        '\u{00A0}' => " ",
        '\u{20AC}' => "EUR",
        '\u{00A9}' => "(C)",
        '\u{00AE}' => "(R)",
        '\u{2122}' => "(TM)",
        '\u{00AB}' => "<<",
        '\u{00BB}' => ">>",
        _ => return None,
    })
}

const SUPPORTED_ENCODINGS: &[&str] = &[
    "ASCII",
    "ISO-8859-1",
    "LATIN1",
    "UTF-16",
    "UTF-16BE",
    "UTF-16LE",
    "UTF-8",
];

/// One step of decoding.
enum Decoded {
    Char(char),
    /// Invalid sequence; the returned length says how many bytes to skip.
    Invalid,
    /// Truncated sequence at the end of input.
    Incomplete,
}

/// Decode the char at `input[pos..]`, returning it and the bytes consumed.
fn decode_one(input: &[u8], pos: usize, charset: Charset, big_endian: bool) -> (Decoded, usize) {
    let rest = &input[pos..];
    match charset {
        Charset::Utf8 => {
            let b = rest[0];
            if b < 0x80 {
                return (Decoded::Char(b as char), 1);
            }
            let chunk = &rest[..rest.len().min(4)];
            match std::str::from_utf8(chunk) {
                Ok(s) => first_char(s),
                Err(e) if e.valid_up_to() > 0 => {
                    // valid_up_to() is a char boundary, so this cannot fail.
                    first_char(std::str::from_utf8(&chunk[..e.valid_up_to()]).unwrap_or("\0"))
                }
                Err(e) => match e.error_len() {
                    Some(n) => (Decoded::Invalid, n),
                    None => (Decoded::Incomplete, rest.len()),
                },
            }
        }
        Charset::Ascii => {
            let b = rest[0];
            if b < 0x80 {
                (Decoded::Char(b as char), 1)
            } else {
                (Decoded::Invalid, 1)
            }
        }
        Charset::Latin1 => (Decoded::Char(rest[0] as char), 1),
        Charset::Utf16 | Charset::Utf16Le | Charset::Utf16Be => {
            let unit = |i: usize| -> Option<u16> {
                let b = rest.get(i..i + 2)?;
                Some(if big_endian {
                    u16::from_be_bytes([b[0], b[1]])
                } else {
                    u16::from_le_bytes([b[0], b[1]])
                })
            };
            let Some(first) = unit(0) else {
                return (Decoded::Incomplete, rest.len());
            };
            match first {
                0xD800..=0xDBFF => match unit(2) {
                    None => (Decoded::Incomplete, rest.len()),
                    Some(second @ 0xDC00..=0xDFFF) => {
                        let cp = 0x10000
                            + ((u32::from(first) - 0xD800) << 10)
                            + (u32::from(second) - 0xDC00);
                        match char::from_u32(cp) {
                            Some(c) => (Decoded::Char(c), 4),
                            None => (Decoded::Invalid, 2),
                        }
                    }
                    Some(_) => (Decoded::Invalid, 2),
                },
                0xDC00..=0xDFFF => (Decoded::Invalid, 2),
                _ => match char::from_u32(u32::from(first)) {
                    Some(c) => (Decoded::Char(c), 2),
                    None => (Decoded::Invalid, 2),
                },
            }
        }
        // Decoded by `Converter::convert_other`, which keeps decoder state.
        #[cfg(feature = "iconv_charsets")]
        Charset::Other(_) => (Decoded::Invalid, rest.len()),
    }
}

fn first_char(s: &str) -> (Decoded, usize) {
    match s.chars().next() {
        Some(c) => (Decoded::Char(c), c.len_utf8()),
        None => (Decoded::Invalid, 1),
    }
}

/// Encode one char. Returns false when the target cannot hold it.
fn encode_one(
    ch: char,
    charset: Charset,
    encoder: &mut Option<CharsetEncoder>,
    out: &mut BudgetedBytes,
) -> std::result::Result<bool, crate::limits::LimitExceeded> {
    let mut buf = [0u8; 4];
    #[cfg(not(feature = "iconv_charsets"))]
    let _ = encoder;
    match charset {
        Charset::Utf8 => out.try_extend_from_slice(ch.encode_utf8(&mut buf).as_bytes())?,
        Charset::Ascii if ch.is_ascii() => out.try_push(ch as u8)?,
        Charset::Latin1 if (ch as u32) < 0x100 => out.try_push(ch as u32 as u8)?,
        Charset::Ascii | Charset::Latin1 => return Ok(false),
        Charset::Utf16 | Charset::Utf16Le | Charset::Utf16Be => {
            let mut units = [0u16; 2];
            for u in ch.encode_utf16(&mut units) {
                let bytes = if charset == Charset::Utf16Be {
                    u.to_be_bytes()
                } else {
                    u.to_le_bytes()
                };
                out.try_extend_from_slice(&bytes)?;
            }
        }
        #[cfg(feature = "iconv_charsets")]
        Charset::Other(encoding) => {
            let encoder = encoder.get_or_insert_with(|| encoding.new_encoder());
            let mut tmp = [0u8; 16];
            let (result, _, written) = encoder.encode_from_utf8_without_replacement(
                ch.encode_utf8(&mut buf),
                &mut tmp,
                false,
            );
            // Stateful encoders (ISO-2022-JP) may emit an escape first.
            out.try_extend_from_slice(&tmp[..written])?;
            return Ok(result == encoding_rs::EncoderResult::InputEmpty);
        }
    }
    Ok(true)
}

#[cfg(feature = "iconv_charsets")]
type CharsetEncoder = encoding_rs::Encoder;
#[cfg(not(feature = "iconv_charsets"))]
type CharsetEncoder = ();

/// Why a conversion stopped early.
enum ConvertError {
    Illegal(usize),
    Incomplete,
}

impl ConvertError {
    fn message(&self) -> String {
        match self {
            Self::Illegal(pos) => format!("iconv: illegal input sequence at position {pos}\n"),
            Self::Incomplete => {
                "iconv: incomplete character or shift sequence at end of buffer\n".to_string()
            }
        }
    }
}

struct Converter {
    from: Charset,
    to: Charset,
    translit: bool,
    /// `-c` or `//IGNORE`: drop what cannot be converted.
    skip: bool,
    /// Set when `skip` dropped anything (exit status 1).
    skipped: bool,
    bom_written: bool,
    /// Encoder state for `Charset::Other` targets, kept across files.
    encoder: Option<CharsetEncoder>,
}

impl Converter {
    /// Convert one input file, appending to `out`.
    fn convert(
        &mut self,
        mut input: InputPieces,
        out: &mut BudgetedBytes,
        budget: Option<&ExecutionBudget>,
    ) -> Result<std::result::Result<(), ConvertError>> {
        if self.to == Charset::Utf16 && !self.bom_written {
            out.try_extend_from_slice(&[0xFF, 0xFE])?;
            self.bom_written = true;
        }
        if let Some(budget) = budget {
            budget.consume_work(input.len() as u64)?;
        }
        #[cfg(feature = "iconv_charsets")]
        if let Charset::Other(encoding) = self.from {
            return self.convert_other(encoding, input, out);
        }
        // `data` starts at `base` in the input: what the last piece left of a
        // character, and the piece after it.
        let mut data = input.next().unwrap_or_default();
        let (mut base, mut pos) = (0, 0);
        let mut big_endian = self.from == Charset::Utf16Be;
        if self.from == Charset::Utf16 {
            pos = match data.get(..2) {
                Some([0xFF, 0xFE]) => 2,
                Some([0xFE, 0xFF]) => {
                    big_endian = true;
                    2
                }
                _ => 0,
            };
        }
        loop {
            while pos < data.len() {
                let (decoded, len) = decode_one(&data, pos, self.from, big_endian);
                match decoded {
                    Decoded::Char(ch) => {
                        if let Err(e) = self.take(ch, base + pos, out)? {
                            return Ok(Err(e));
                        }
                    }
                    Decoded::Invalid if self.skip => self.skipped = true,
                    Decoded::Invalid => return Ok(Err(ConvertError::Illegal(base + pos))),
                    // The next piece has the rest of it.
                    Decoded::Incomplete if input.len() > 0 => break,
                    // `-c` keeps what converted from a file cut mid-character.
                    Decoded::Incomplete if self.skip => self.skipped = true,
                    Decoded::Incomplete => return Ok(Err(ConvertError::Incomplete)),
                }
                pos += len;
            }
            let mut rest = data.split_off(pos);
            drop(data);
            let Some(piece) = input.next() else {
                return Ok(Ok(()));
            };
            base += pos;
            pos = 0;
            data = if rest.is_empty() {
                piece
            } else {
                rest.extend_from_slice(&piece);
                rest
            };
        }
    }

    /// Write one decoded char that started at input byte `pos`.
    fn take(
        &mut self,
        ch: char,
        pos: usize,
        out: &mut BudgetedBytes,
    ) -> Result<std::result::Result<(), ConvertError>> {
        if !self.emit(ch, out)? {
            if self.skip {
                self.skipped = true;
            } else {
                return Ok(Err(ConvertError::Illegal(pos)));
            }
        }
        Ok(Ok(()))
    }

    /// Decode with encoding_rs. Bytes are fed one at a time so every char
    /// and every malformed sequence gets its exact input position.
    #[cfg(feature = "iconv_charsets")]
    fn convert_other(
        &mut self,
        encoding: &'static encoding_rs::Encoding,
        input: InputPieces,
        out: &mut BudgetedBytes,
    ) -> Result<std::result::Result<(), ConvertError>> {
        use encoding_rs::DecoderResult;
        let mut decoder = encoding.new_decoder_without_bom_handling();
        let mut buf = [0u8; 64];
        let mut char_start = 0;
        let mut bytes = input.flatten();
        for i in 0.. {
            let byte = bytes.next();
            let last = byte.is_none();
            let mut src = byte.as_slice();
            loop {
                let (result, read, written) =
                    decoder.decode_to_utf8_without_replacement(src, &mut buf, last);
                src = &src[read..];
                // Input bytes the decoder has taken so far.
                let consumed = i + usize::from(!last) - src.len();
                // decode_to_utf8 writes whole UTF-8 chars only.
                let text = std::str::from_utf8(&buf[..written]).unwrap_or_default();
                for ch in text.chars() {
                    if let Err(e) = self.take(ch, char_start, out)? {
                        return Ok(Err(e));
                    }
                }
                if written > 0 {
                    char_start = consumed;
                }
                match result {
                    DecoderResult::InputEmpty => break,
                    DecoderResult::OutputFull => continue,
                    DecoderResult::Malformed(_, _) if self.skip => self.skipped = true,
                    DecoderResult::Malformed(_, _) if last => {
                        return Ok(Err(ConvertError::Incomplete));
                    }
                    DecoderResult::Malformed(bad, after) => {
                        let pos = consumed.saturating_sub(usize::from(bad) + usize::from(after));
                        return Ok(Err(ConvertError::Illegal(pos)));
                    }
                }
                char_start = consumed;
            }
            if last {
                break;
            }
        }
        Ok(Ok(()))
    }

    /// Flush a stateful target encoder (ISO-2022-JP returns to ASCII).
    fn finish(&mut self, out: &mut BudgetedBytes) -> Result<()> {
        #[cfg(feature = "iconv_charsets")]
        if let Some(encoder) = self.encoder.as_mut() {
            let mut tmp = [0u8; 16];
            let (_, _, written) = encoder.encode_from_utf8_without_replacement("", &mut tmp, true);
            out.try_extend_from_slice(&tmp[..written])?;
        }
        #[cfg(not(feature = "iconv_charsets"))]
        let _ = out;
        Ok(())
    }

    /// Encode `ch`, transliterating when asked. False when it cannot be written.
    fn emit(
        &mut self,
        ch: char,
        out: &mut BudgetedBytes,
    ) -> std::result::Result<bool, crate::limits::LimitExceeded> {
        if encode_one(ch, self.to, &mut self.encoder, out)? {
            return Ok(true);
        }
        if !self.translit {
            return Ok(false);
        }
        let mark = out.len();
        if let Some(rep) = transliterate(ch) {
            let mut ok = true;
            for c in rep.chars() {
                ok &= encode_one(c, self.to, &mut self.encoder, out)?;
            }
            if ok {
                return Ok(true);
            }
            out.truncate(mark);
        }
        encode_one('?', self.to, &mut self.encoder, out)
    }
}

const USAGE: &str = "Usage: iconv [OPTION...] [FILE...]\nConvert encoding of given files from one encoding to another.\n\n  -f, --from-code=NAME\tencoding of original text\n  -t, --to-code=NAME\tencoding for output (suffixes //TRANSLIT, //IGNORE)\n  -c\t\t\tomit invalid characters from output\n  -o, --output=FILE\toutput file, not written if conversion stops on an error\n  -s, --silent\t\tsuppress warnings\n  -l, --list\t\tlist all known coded character sets\n      --help\t\tdisplay this help and exit\n      --version\t\toutput version information and exit\n";

#[async_trait]
impl Builtin for Iconv {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version_permuted(
            ctx.args,
            USAGE,
            Some("iconv (bashkit) 0.2"),
            &["-f", "-t", "-o", "--from-code", "--to-code", "--output"],
        ) {
            return Ok(r);
        }
        let mut from_enc: Option<String> = None;
        let mut to_enc: Option<String> = None;
        let mut output: Option<String> = None;
        let mut files: Vec<String> = Vec::new();
        let mut list = false;
        let mut omit_invalid = false;

        let args = ctx.args;
        let mut i = 0;
        let mut options_done = false;
        while i < args.len() {
            let arg = args[i].as_str();
            i += 1;
            if options_done || arg == "-" || !arg.starts_with('-') {
                files.push(arg.to_string());
                continue;
            }
            // Options that take a value: -f X, -fX, --from-code=X, --from-code X.
            let valued = [
                ("-f", "--from-code"),
                ("-t", "--to-code"),
                ("-o", "--output"),
            ];
            let mut matched = None;
            for (idx, (short, long)) in valued.iter().enumerate() {
                let value = if arg == *short || arg == *long {
                    match args.get(i) {
                        Some(v) => {
                            i += 1;
                            Some(v.clone())
                        }
                        None => {
                            return Ok(Self::err(
                                format!("option '{arg}' requires an argument"),
                                1,
                            ));
                        }
                    }
                } else if let Some(v) = arg.strip_prefix(&format!("{long}=")) {
                    Some(v.to_string())
                } else if arg.len() > 2 && arg.starts_with(short) && !arg.starts_with("--") {
                    Some(arg[2..].to_string())
                } else {
                    None
                };
                if let Some(v) = value {
                    matched = Some((idx, v));
                    break;
                }
            }
            if let Some((idx, v)) = matched {
                match idx {
                    0 => from_enc = Some(v),
                    1 => to_enc = Some(v),
                    _ => output = Some(v),
                }
                continue;
            }
            match arg {
                "--" => options_done = true,
                "-l" | "--list" => list = true,
                "-c" => omit_invalid = true,
                "-s" | "--silent" => {}
                _ if arg.len() > 1
                    && !arg.starts_with("--")
                    && arg[1..].chars().all(|c| matches!(c, 'c' | 's' | 'l')) =>
                {
                    omit_invalid |= arg.contains('c');
                    list |= arg.contains('l');
                }
                // glibc argp's usage error: EX_USAGE (64).
                _ => {
                    let what = match arg.strip_prefix("--") {
                        Some(_) => format!("unrecognized option '{arg}'"),
                        None => {
                            let bad = arg[1..]
                                .chars()
                                .find(|c| !matches!(c, 'c' | 's' | 'l'))
                                .unwrap_or('-');
                            format!("invalid option -- '{bad}'")
                        }
                    };
                    return Ok(Self::err(
                        format!(
                            "{what}\nTry `iconv --help' or `iconv --usage' for more information."
                        ),
                        64,
                    ));
                }
            }
        }

        if list {
            let mut out = String::new();
            let names = SUPPORTED_ENCODINGS.iter();
            #[cfg(feature = "iconv_charsets")]
            let names = names.chain(charsets::NAMES.iter());
            for enc in names {
                out.push_str(enc);
                out.push('\n');
            }
            return Ok(ExecResult::ok(out));
        }

        let from = match &from_enc {
            Some(f) => match parse_encoding_spec(f) {
                Some(spec) => spec.charset,
                None => return Ok(Self::err(format!("unsupported encoding '{f}'"), 1)),
            },
            None => return Ok(Self::err("missing source encoding (-f)", 1)),
        };
        let to = match &to_enc {
            Some(t) => match parse_encoding_spec(t) {
                Some(spec) => spec,
                None => return Ok(Self::err(format!("unsupported encoding '{t}'"), 1)),
            },
            None => return Ok(Self::err("missing target encoding (-t)", 1)),
        };

        if files.is_empty() {
            if ctx.stdin.is_none() {
                return Ok(Self::err(
                    "no input (provide file argument or pipe stdin)",
                    1,
                ));
            }
            files.push("-".to_string());
        }

        let budget = ctx
            .execution_budget()
            .map(|budget| {
                budget
                    .try_with(Clone::clone)
                    .map_err(|_| crate::Error::Cancelled)
            })
            .transpose()?;
        let mut out = BudgetedBytes::new(budget.as_ref())?;
        let mut converter = Converter {
            from,
            to: to.charset,
            translit: to.translit,
            skip: omit_invalid || to.ignore,
            skipped: false,
            bom_written: false,
            encoder: None,
        };

        let mut failure: Option<String> = None;
        let mut unreadable = super::OperandErrors::default();
        for file in &files {
            let input: InputPieces = if file == "-" {
                if ctx.stdin.is_some_and(crate::StreamData::is_closed_stdin) {
                    unreadable.note("iconv: error while reading the input: Bad file descriptor");
                    continue;
                }
                ctx.take_stdin().unwrap_or_default().into()
            } else {
                let path = resolve_path(ctx.cwd, file);
                match ctx.fs.read_file(&path).await {
                    Ok(bytes) => bytes.into(),
                    // Reported; the other operands are still converted (#3158).
                    Err(e) => {
                        unreadable.note(format!(
                            "iconv: cannot open input file `{file}': {}",
                            crate::error::io_error_reason(&e)
                        ));
                        continue;
                    }
                }
            };
            if let Err(e) = converter.convert(input, &mut out, budget.as_ref())? {
                failure = Some(e.message());
                break;
            }
        }
        if failure.is_none() {
            converter.finish(&mut out)?;
        }

        let (bytes, _lease) = out.into_parts();
        let exit_code = i32::from(failure.is_some() || converter.skipped);

        if let Some(target) = output {
            // A conversion that stopped never replaces the file; `-c` drops
            // were requested and still write.
            if let Some(msg) = failure {
                return Ok(ExecResult::err(msg, 1));
            }
            let path = resolve_path(ctx.cwd, &target);
            if let Err(e) = ctx.fs.write_file(&path, &bytes).await {
                return Ok(Self::err_path(
                    &target,
                    crate::error::io_error_reason(&e),
                    1,
                ));
            }
            return Ok(unreadable.finish(ExecResult::with_code(String::new(), exit_code)));
        }

        let mut result = ExecResult::ok_bytes(bytes);
        result.exit_code = exit_code;
        if let Some(msg) = failure {
            result.stderr = msg.into();
        }
        Ok(unreadable.finish(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use crate::fs::{FileSystem, InMemoryFs};

    async fn run_bytes(args: &[&str], stdin: Option<&[u8]>, fs: Arc<InMemoryFs>) -> ExecResult {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/");
        let fs_dyn = fs as Arc<dyn FileSystem>;
        let stdin: Option<&'static crate::StreamData> =
            stdin.map(|b| &*Box::leak(Box::new(crate::StreamData::from(b.to_vec()))));
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs: fs_dyn,
            stdin,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };
        Iconv.execute(ctx).await.unwrap()
    }

    async fn run(args: &[&str], stdin: Option<&str>) -> ExecResult {
        run_bytes(args, stdin.map(str::as_bytes), Arc::new(InMemoryFs::new())).await
    }

    async fn fs_with(path: &str, bytes: &[u8]) -> Arc<InMemoryFs> {
        let fs = Arc::new(InMemoryFs::new());
        fs.write_file(Path::new(path), bytes).await.unwrap();
        fs
    }

    // --- positive ---

    #[tokio::test]
    async fn list_encodings() {
        let r = run(&["-l"], None).await;
        assert_eq!(r.exit_code, 0);
        for name in ["UTF-8", "ASCII", "LATIN1", "UTF-16LE", "UTF-16BE"] {
            assert!(r.stdout.contains(name), "{name}");
        }
    }

    #[tokio::test]
    async fn utf8_to_ascii() {
        let r = run(&["-f", "UTF-8", "-t", "ASCII"], Some("hello")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "hello");
    }

    #[tokio::test]
    async fn utf8_to_latin1_writes_latin1_bytes() {
        let r = run(&["-f", "UTF-8", "-t", "LATIN1"], Some("caf\u{e9}")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout.as_bytes(), b"caf\xe9");
    }

    #[tokio::test]
    async fn repairs_double_encoded_utf8() {
        // "Köln" encoded as UTF-8, then read as Latin-1 and encoded again.
        let r = run(&["-f", "utf-8", "-t", "latin1"], Some("K\u{c3}\u{b6}ln")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout.as_bytes(), "Köln".as_bytes());
    }

    #[tokio::test]
    async fn latin1_file_to_utf8() {
        let fs = fs_with("/test.txt", b"caf\xe9").await;
        let r = run_bytes(&["-f", "LATIN1", "-t", "UTF-8", "/test.txt"], None, fs).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "caf\u{e9}");
    }

    #[tokio::test]
    async fn latin1_stdin_bytes_to_utf8() {
        let fs = Arc::new(InMemoryFs::new());
        let r = run_bytes(&["-f", "latin1", "-t", "utf-8"], Some(b"K\xf6ln"), fs).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "Köln");
    }

    #[tokio::test]
    async fn utf16_output_has_bom_and_le_units() {
        let r = run(&["-f", "utf-8", "-t", "utf-16"], Some("aé€")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(
            r.stdout.as_bytes(),
            &[0xFF, 0xFE, b'a', 0, 0xE9, 0, 0xAC, 0x20]
        );
    }

    #[tokio::test]
    async fn utf16le_and_be_output_have_no_bom() {
        let r = run(&["-f", "utf-8", "-t", "UTF-16LE"], Some("ab")).await;
        assert_eq!(r.stdout.as_bytes(), b"a\0b\0");
        let r = run(&["-f", "utf-8", "-t", "UTF-16BE"], Some("ab")).await;
        assert_eq!(r.stdout.as_bytes(), b"\0a\0b");
    }

    #[tokio::test]
    async fn utf16_surrogate_pair_round_trip() {
        let r = run(&["-f", "utf-8", "-t", "utf-16be"], Some("😀")).await;
        assert_eq!(r.stdout.as_bytes(), &[0xD8, 0x3D, 0xDE, 0x00]);
        let fs = Arc::new(InMemoryFs::new());
        let r = run_bytes(
            &["-f", "utf-16be", "-t", "utf-8"],
            Some(&[0xD8, 0x3D, 0xDE, 0x00]),
            fs,
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "😀");
    }

    #[tokio::test]
    async fn utf16_input_honours_bom() {
        let fs = Arc::new(InMemoryFs::new());
        let be = run_bytes(
            &["-f", "utf-16", "-t", "utf-8"],
            Some(b"\xFE\xFF\0h\0i"),
            fs.clone(),
        )
        .await;
        assert_eq!(be.stdout, "hi");
        let le = run_bytes(
            &["-f", "utf-16", "-t", "utf-8"],
            Some(b"\xFF\xFEh\0i\0"),
            fs.clone(),
        )
        .await;
        assert_eq!(le.stdout, "hi");
        let none = run_bytes(&["-f", "utf-16", "-t", "utf-8"], Some(b"h\0i\0"), fs).await;
        assert_eq!(none.stdout, "hi");
    }

    #[tokio::test]
    async fn utf16le_input_keeps_bom_as_character() {
        let fs = Arc::new(InMemoryFs::new());
        let r = run_bytes(&["-f", "utf-16le", "-t", "utf-8"], Some(b"\xFF\xFEa\0"), fs).await;
        assert_eq!(r.stdout, "\u{FEFF}a");
    }

    #[tokio::test]
    async fn identity_conversion() {
        let r = run(&["-f", "UTF-8", "-t", "UTF-8"], Some("hello world\n")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "hello world\n");
    }

    #[tokio::test]
    async fn attached_and_long_option_forms() {
        for args in [
            &["-futf-8", "-tlatin1"][..],
            &["--from-code=utf-8", "--to-code=latin1"][..],
            &["--from-code", "utf-8", "--to-code", "latin1"][..],
        ] {
            let r = run(args, Some("é")).await;
            assert_eq!(r.exit_code, 0, "{}", args.join(" "));
            assert_eq!(r.stdout.as_bytes(), b"\xe9", "{}", args.join(" "));
        }
    }

    #[tokio::test]
    async fn multiple_files_are_concatenated() {
        let fs = fs_with("/a", b"\xe9").await;
        fs.write_file(Path::new("/b"), b"\xf6").await.unwrap();
        let r = run_bytes(&["-f", "latin1", "-t", "utf-8", "/a", "/b"], None, fs).await;
        assert_eq!(r.stdout, "éö");
    }

    #[tokio::test]
    async fn translit_to_ascii() {
        let r = run(
            &["-f", "UTF-8", "-t", "ascii//translit"],
            Some("café naïve"),
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "cafe naive");
    }

    #[tokio::test]
    async fn translit_multi_char_and_unknown() {
        let r = run(
            &["-f", "UTF-8", "-t", "ASCII//TRANSLIT"],
            Some("Straße 5€ Ж"),
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout, "Strasse 5EUR ?");
    }

    #[tokio::test]
    async fn translit_keeps_chars_the_target_holds() {
        let r = run(&["-f", "UTF-8", "-t", "latin1//TRANSLIT"], Some("é€")).await;
        assert_eq!(r.exit_code, 0);
        assert_eq!(r.stdout.as_bytes(), b"\xe9EUR");
    }

    // --- -o ---

    #[tokio::test]
    async fn output_file_in_place() {
        let fs = fs_with("/data.csv", b"K\xf6ln\n").await;
        let r = run_bytes(
            &["-f", "cp819", "-t", "utf-8", "-o", "/data.csv", "/data.csv"],
            None,
            fs.clone(),
        )
        .await;
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.is_empty());
        assert_eq!(
            fs.read_file(Path::new("/data.csv")).await.unwrap(),
            "Köln\n".as_bytes()
        );
    }

    #[tokio::test]
    async fn output_file_untouched_on_failure() {
        let original = b"K\xf6ln\n";
        let fs = fs_with("/data.csv", original).await;
        let r = run_bytes(
            &[
                "-f",
                "utf-8",
                "-t",
                "latin1",
                "-o",
                "/data.csv",
                "/data.csv",
            ],
            None,
            fs.clone(),
        )
        .await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("illegal input sequence at position 1"));
        assert_eq!(
            fs.read_file(Path::new("/data.csv")).await.unwrap(),
            original
        );
    }

    // --- -c / //IGNORE ---

    #[tokio::test]
    async fn omit_invalid_input_bytes() {
        let fs = Arc::new(InMemoryFs::new());
        let r = run_bytes(&["-c", "-f", "utf-8", "-t", "utf-8"], Some(b"a\xffb\n"), fs).await;
        assert_eq!(r.exit_code, 1);
        assert_eq!(r.stdout, "ab\n");
        assert!(r.stderr.is_empty());
    }

    #[tokio::test]
    async fn omit_truncated_trailing_char() {
        let fs = Arc::new(InMemoryFs::new());
        let r = run_bytes(&["-c", "-f", "utf-8", "-t", "latin1"], Some(b"a\xc3"), fs).await;
        assert_eq!(r.exit_code, 1);
        assert_eq!(r.stdout, "a");
    }

    #[tokio::test]
    async fn omit_unencodable_chars() {
        for args in [
            &["-c", "-f", "utf-8", "-t", "latin1"][..],
            &["-f", "utf-8", "-t", "latin1//IGNORE"][..],
        ] {
            let r = run(args, Some("aЖé\n")).await;
            assert_eq!(r.exit_code, 1, "{}", args.join(" "));
            assert_eq!(r.stdout.as_bytes(), b"a\xe9\n", "{}", args.join(" "));
        }
    }

    #[tokio::test]
    async fn omit_with_output_file_still_writes() {
        let fs = fs_with("/in", b"a\xffb").await;
        let r = run_bytes(
            &["-c", "-f", "utf-8", "-t", "utf-8", "-o", "/out", "/in"],
            None,
            fs.clone(),
        )
        .await;
        assert_eq!(r.exit_code, 1);
        assert_eq!(fs.read_file(Path::new("/out")).await.unwrap(), b"ab");
    }

    #[tokio::test]
    async fn omit_in_place_rewrites_with_dropped_bytes() {
        let fs = fs_with("/data", b"a\xffb\n").await;
        let r = run_bytes(
            &["-c", "-f", "utf-8", "-t", "utf-8", "-o", "/data", "/data"],
            None,
            fs.clone(),
        )
        .await;
        assert_eq!(r.exit_code, 1);
        assert_eq!(fs.read_file(Path::new("/data")).await.unwrap(), b"ab\n");
    }

    #[tokio::test]
    async fn empty_suffixes_are_accepted_like_glibc() {
        for target in ["UTF-8//", "ASCII//,,", "ASCII//TRANSLIT//"] {
            let r = run(&["-f", "utf-8", "-t", target], Some("ab")).await;
            assert_eq!(r.exit_code, 0, "{target}");
            assert_eq!(r.stdout, "ab", "{target}");
        }
    }

    #[tokio::test]
    async fn silent_keeps_error_messages_like_glibc() {
        let r = run(&["-s", "-f", "utf-8", "-t", "ascii"], Some("aé")).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("illegal input sequence"));
    }

    #[tokio::test]
    async fn omit_broken_utf16() {
        let fs = Arc::new(InMemoryFs::new());
        // lone high surrogate, then 'a', then odd trailing byte
        let r = run_bytes(
            &["-c", "-f", "utf-16le", "-t", "utf-8"],
            Some(b"\x00\xD8a\0x"),
            fs,
        )
        .await;
        assert_eq!(r.exit_code, 1);
        assert_eq!(r.stdout, "a");
    }

    // --- negative ---

    #[tokio::test]
    async fn unencodable_char_stops_with_prefix() {
        let r = run(&["-f", "UTF-8", "-t", "ASCII"], Some("caf\u{e9}!")).await;
        assert_eq!(r.exit_code, 1);
        assert_eq!(r.stdout, "caf");
        assert_eq!(r.stderr, "iconv: illegal input sequence at position 3\n");
    }

    #[tokio::test]
    async fn invalid_utf8_input_reports_position() {
        let fs = Arc::new(InMemoryFs::new());
        let r = run_bytes(&["-f", "utf-8", "-t", "utf-16le"], Some(b"ab\xffc"), fs).await;
        assert_eq!(r.exit_code, 1);
        assert_eq!(r.stdout.as_bytes(), b"a\0b\0");
        assert!(r.stderr.contains("position 2"));
    }

    #[tokio::test]
    async fn truncated_input_is_incomplete() {
        let fs = Arc::new(InMemoryFs::new());
        let r = run_bytes(
            &["-f", "utf-8", "-t", "utf-8"],
            Some(b"a\xe2\x82"),
            fs.clone(),
        )
        .await;
        assert_eq!(r.exit_code, 1);
        assert_eq!(r.stdout, "a");
        assert!(r.stderr.contains("incomplete character"));
        let r = run_bytes(&["-f", "utf-16le", "-t", "utf-8"], Some(b"a\0b"), fs).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("incomplete character"));
    }

    #[tokio::test]
    async fn invalid_ascii_input() {
        let fs = Arc::new(InMemoryFs::new());
        let r = run_bytes(&["-f", "ascii", "-t", "utf-8"], Some(b"a\x80"), fs).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("position 1"));
    }

    #[tokio::test]
    async fn missing_from_encoding() {
        let r = run(&["-t", "ASCII"], Some("hi")).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("missing source encoding"));
    }

    #[tokio::test]
    async fn missing_to_encoding() {
        let r = run(&["-f", "ASCII"], Some("hi")).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("missing target encoding"));
    }

    #[tokio::test]
    async fn missing_option_argument() {
        for flag in ["-f", "-t", "-o", "--output"] {
            let r = run(&["-f", "utf-8", "-t", "ascii", flag], Some("hi")).await;
            assert_eq!(r.exit_code, 1, "{flag}");
            assert!(r.stderr.contains("requires an argument"), "{flag}");
        }
    }

    #[tokio::test]
    async fn unsupported_encoding() {
        let r = run(&["-f", "EBCDIC", "-t", "UTF-8"], Some("hi")).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("unsupported encoding"));
    }

    #[tokio::test]
    async fn unsupported_target_suffix() {
        for target in ["ASCII//BAD", "UTF-8//TRANSLIT//NOPE"] {
            let r = run(&["-f", "UTF-8", "-t", target], Some("hi")).await;
            assert_eq!(r.exit_code, 1, "target should be rejected: {target}");
            assert!(r.stderr.contains("unsupported encoding"));
        }
    }

    #[tokio::test]
    async fn unknown_option() {
        let r = run(&["-f", "utf-8", "-t", "ascii", "-x"], Some("hi")).await;
        assert_eq!(r.exit_code, 64);
        assert!(r.stderr.contains("invalid option -- 'x'"));
    }

    #[tokio::test]
    async fn no_input() {
        let r = run(&["-f", "UTF-8", "-t", "ASCII"], None).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("no input"));
    }

    #[tokio::test]
    async fn file_not_found() {
        let r = run(&["-f", "UTF-8", "-t", "ASCII", "/nope.txt"], None).await;
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("/nope.txt"));
    }

    #[tokio::test]
    async fn arbitrary_bytes_never_panic() {
        // Every single byte and byte pair, through every source charset.
        let fs = Arc::new(InMemoryFs::new());
        let mut inputs: Vec<Vec<u8>> = (0u8..=255).map(|b| vec![b]).collect();
        inputs.push((0u8..=255).collect());
        inputs.push(vec![0xF4, 0x90, 0x80, 0x80]);
        inputs.push(vec![0xED, 0xA0, 0x80]);
        for from in ["utf-8", "ascii", "latin1", "utf-16", "utf-16le", "utf-16be"] {
            for input in &inputs {
                for flags in [&["-c"][..], &[][..]] {
                    let mut args = flags.to_vec();
                    args.extend(["-f", from, "-t", "utf-16"]);
                    let _ = run_bytes(&args, Some(input), fs.clone()).await;
                }
            }
        }
    }

    // --- code pages (iconv_charsets) ---

    #[cfg(feature = "iconv_charsets")]
    mod charsets {
        use super::*;

        #[tokio::test]
        async fn cp1252_export_to_utf8() {
            // "Köln – 5€" from an Excel CSV export (cp1252).
            let fs = fs_with("/e.csv", b"K\xf6ln \x96 5\x80\n").await;
            let r = run_bytes(&["-f", "cp1252", "-t", "utf-8", "/e.csv"], None, fs).await;
            assert_eq!(r.exit_code, 0);
            assert_eq!(r.stdout, "Köln – 5€\n");
        }

        #[tokio::test]
        async fn cp1250_and_iso_8859_15() {
            let fs = Arc::new(InMemoryFs::new());
            let r = run_bytes(
                &["-f", "CP1250", "-t", "UTF-8"],
                Some(b"\x8a\xe8"),
                fs.clone(),
            )
            .await;
            assert_eq!(r.stdout, "Šč");
            let r = run_bytes(
                &["-f", "ISO-8859-15", "-t", "UTF-8"],
                Some(b"\xa4"),
                fs.clone(),
            )
            .await;
            assert_eq!(r.stdout, "€");
            let r = run_bytes(&["-f", "latin9", "-t", "UTF-8"], Some(b"\xa4"), fs).await;
            assert_eq!(r.stdout, "€");
        }

        #[tokio::test]
        async fn utf8_to_code_page_bytes() {
            let r = run(&["-f", "utf-8", "-t", "windows-1250"], Some("Šč")).await;
            assert_eq!(r.exit_code, 0);
            assert_eq!(r.stdout.as_bytes(), b"\x8a\xe8");
            let r = run(&["-f", "utf-8", "-t", "cp1252"], Some("5€")).await;
            assert_eq!(r.stdout.as_bytes(), b"5\x80");
        }

        #[tokio::test]
        async fn latin1_and_ascii_are_not_windows_1252() {
            // WHATWG would read 0x80 as € under these labels; iconv must not.
            let fs = Arc::new(InMemoryFs::new());
            let r = run_bytes(
                &["-f", "ISO_8859-1:1987", "-t", "utf-8"],
                Some(b"\x80"),
                fs.clone(),
            )
            .await;
            assert_eq!(r.stdout, "\u{80}");
            let r = run_bytes(&["-f", "csASCII", "-t", "utf-8"], Some(b"\x80"), fs).await;
            assert_eq!(r.exit_code, 1);
        }

        #[tokio::test]
        async fn multibyte_charsets_round_trip() {
            for (name, text) in [
                ("shift_jis", "日本語テキスト"),
                ("euc-jp", "日本語"),
                ("gbk", "中文"),
                ("gb18030", "中文😀"),
                ("big5", "中文"),
                ("euc-kr", "한국어"),
                ("iso-2022-jp", "日本 abc"),
                ("koi8-r", "Привет"),
            ] {
                let enc = run(&["-f", "utf-8", "-t", name], Some(text)).await;
                assert_eq!(enc.exit_code, 0, "{name}");
                let fs = Arc::new(InMemoryFs::new());
                let dec = run_bytes(
                    &["-f", name, "-t", "utf-8"],
                    Some(enc.stdout.as_bytes()),
                    fs,
                )
                .await;
                assert_eq!(dec.exit_code, 0, "{name}");
                assert_eq!(dec.stdout, text, "{name}");
            }
        }

        #[tokio::test]
        async fn unmappable_char_reports_position_without_ncr() {
            let r = run(&["-f", "utf-8", "-t", "cp1252"], Some("aЖb")).await;
            assert_eq!(r.exit_code, 1);
            assert_eq!(r.stdout, "a");
            assert!(r.stderr.contains("position 1"));
            let r = run(&["-c", "-f", "utf-8", "-t", "cp1252"], Some("aЖb")).await;
            assert_eq!(r.exit_code, 1);
            assert_eq!(r.stdout, "ab");
            let r = run(&["-f", "utf-8", "-t", "cp1252//TRANSLIT"], Some("aЖ€")).await;
            assert_eq!(r.stdout.as_bytes(), b"a?\x80");
        }

        #[tokio::test]
        async fn malformed_multibyte_input_reports_position() {
            let fs = Arc::new(InMemoryFs::new());
            // 0x82 0xA0 is a valid Shift_JIS pair; a space is never a trail byte.
            let r = run_bytes(
                &["-f", "shift_jis", "-t", "utf-8"],
                Some(b"ab\x82\xa0\x82 "),
                fs.clone(),
            )
            .await;
            assert_eq!(r.exit_code, 1);
            assert_eq!(r.stdout, "abあ");
            assert!(r.stderr.contains("position 4"), "{}", r.stderr.text_lossy());
            let r = run_bytes(
                &["-c", "-f", "shift_jis", "-t", "utf-8"],
                Some(b"ab\x82 "),
                fs.clone(),
            )
            .await;
            assert_eq!(r.exit_code, 1);
            assert_eq!(r.stdout, "ab ");
            // Lead byte at end of input.
            let r = run_bytes(&["-f", "gbk", "-t", "utf-8"], Some(b"a\x81"), fs).await;
            assert_eq!(r.exit_code, 1);
            assert_eq!(r.stdout, "a");
            assert!(r.stderr.contains("incomplete character"));
        }

        #[tokio::test]
        async fn list_includes_code_pages() {
            let r = run(&["-l"], None).await;
            for name in charsets_names() {
                assert!(r.stdout.contains(name), "{name}");
                let spec = parse_encoding_spec(name);
                assert!(spec.is_some(), "{name} must resolve");
            }
        }

        fn charsets_names() -> &'static [&'static str] {
            super::super::charsets::NAMES
        }

        #[tokio::test]
        async fn replacement_encoding_is_refused() {
            let r = run(&["-f", "csiso2022kr", "-t", "utf-8"], Some("x")).await;
            assert_eq!(r.exit_code, 1);
            assert!(r.stderr.contains("unsupported encoding"));
        }

        #[tokio::test]
        async fn arbitrary_bytes_never_panic_in_code_pages() {
            let fs = Arc::new(InMemoryFs::new());
            let all: Vec<u8> = (0u8..=255).collect();
            let mut inputs: Vec<Vec<u8>> = vec![all.clone()];
            inputs.extend(all.chunks(3).map(<[u8]>::to_vec));
            inputs.extend((0u8..=255).map(|b| vec![b, b'x']));
            for name in charsets_names() {
                for input in &inputs {
                    for flags in [&["-c"][..], &[][..]] {
                        let mut args = flags.to_vec();
                        args.extend(["-f", name, "-t", "utf-16"]);
                        let r = run_bytes(&args, Some(input), fs.clone()).await;
                        // Round-trip back must also hold up.
                        let mut back = flags.to_vec();
                        back.extend(["-f", "utf-16", "-t", name]);
                        let _ = run_bytes(&back, Some(r.stdout.as_bytes()), fs.clone()).await;
                    }
                }
            }
        }
    }
}

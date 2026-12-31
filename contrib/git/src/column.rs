//! Lists in columns: `git column`, `branch --column`, `column.ui`.

use crate::config::Config;
use crate::error::{GitError, Res};
use crate::host::Host;
use crate::pretty::width;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Fill {
    /// Columns first.
    #[default]
    Column,
    Row,
    /// One item per line.
    Plain,
}

/// `always`, `row`, `dense` and so on, in one value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Columns {
    pub(crate) on: bool,
    fill: Fill,
    dense: bool,
}

/// Where the lines go.
pub(crate) struct Frame<'a> {
    pub(crate) width: usize,
    pub(crate) indent: &'a str,
    pub(crate) end: &'a str,
    pub(crate) padding: usize,
}

impl Columns {
    /// Change by a value of the option or the configuration.
    fn set(&mut self, text: &str) -> Result<(), String> {
        let (mut layout, mut switched) = (false, false);
        for word in text.split([' ', ',']).filter(|w| !w.is_empty()) {
            match word {
                "always" => (self.on, switched) = (true, true),
                // Nothing here is a terminal.
                "never" | "auto" => (self.on, switched) = (false, true),
                "plain" => (self.fill, layout) = (Fill::Plain, true),
                "column" => (self.fill, layout) = (Fill::Column, true),
                "row" => (self.fill, layout) = (Fill::Row, true),
                "dense" => self.dense = true,
                "nodense" => self.dense = false,
                other => return Err(format!("unsupported option '{other}'")),
            }
        }
        if layout && !switched {
            self.on = true;
        }
        Ok(())
    }

    /// The setting for a command, from `column.ui` and `column.<command>`.
    pub(crate) fn configured(config: &Config, command: &str) -> Res<Self> {
        let mut out = Self::default();
        for key in ["column.ui".to_string(), format!("column.{command}")] {
            for value in config.all(&key) {
                out.set(value).map_err(|e| GitError::Exit {
                    code: 128,
                    message: format!("error: {e}\nerror: invalid {key} mode {value}\nfatal: bad config variable '{key}'\n"),
                })?;
            }
        }
        Ok(out)
    }

    /// With `--column[=…]` and `--no-column`, as given.
    pub(crate) fn given(mut self, given: &crate::args::Parsed) -> Res<Self> {
        for (name, value) in &given.given {
            match (name.as_str(), value) {
                ("no-column", _) => self.on = false,
                ("column", value) => {
                    self.on = true;
                    if let Some(value) = value {
                        self.set(value).map_err(|e| GitError::error(129, e))?;
                    }
                }
                _ => {}
            }
        }
        Ok(self)
    }

    pub(crate) fn show(self, items: &[String], frame: &Frame) -> String {
        let mut out = String::new();
        if !self.on {
            return items.iter().map(|i| format!("{i}\n")).collect();
        }
        if self.fill == Fill::Plain {
            for item in items {
                out.push_str(&format!("{}{item}{}", frame.indent, frame.end));
            }
            return out;
        }
        if items.is_empty() {
            return out;
        }
        let sizes: Vec<usize> = items.iter().map(|i| width(&plain(i))).collect();
        let count = items.len();
        let indent = width(&plain(frame.indent));
        let widest = sizes.iter().max().copied().unwrap_or(0);
        let mut columns =
            (frame.width.saturating_sub(indent) / (widest + frame.padding).max(1)).clamp(1, count);
        let mut rows = count.div_ceil(columns);
        let place = |x: usize, y: usize, rows: usize, columns: usize| match self.fill {
            Fill::Row => y * columns + x,
            _ => x * rows + y,
        };
        let mut widths = vec![widest; columns];
        if self.dense {
            let fit = |rows: usize, columns: usize| -> Vec<usize> {
                (0..columns)
                    .map(|x| {
                        (0..rows)
                            .filter_map(|y| sizes.get(place(x, y, rows, columns)))
                            .max()
                            .copied()
                            .unwrap_or(0)
                    })
                    .collect()
            };
            while rows > 1 {
                let fewer = rows - 1;
                let more = count.div_ceil(fewer);
                if indent
                    + fit(fewer, more)
                        .iter()
                        .map(|w| w + frame.padding)
                        .sum::<usize>()
                    > frame.width
                {
                    break;
                }
                (rows, columns) = (fewer, more);
            }
            widths = fit(rows, columns);
        }
        for y in 0..rows {
            out.push_str(frame.indent);
            for (x, room) in widths.iter().enumerate() {
                let at = place(x, y, rows, columns);
                let Some(item) = items.get(at) else { break };
                out.push_str(item);
                let last = x + 1 == columns || place(x + 1, y, rows, columns) >= count;
                if !last {
                    out.push_str(&" ".repeat(room + frame.padding - sizes[at]));
                }
            }
            out.push_str(frame.end);
        }
        out
    }
}

/// Without colours.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("\x1b[") {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 2..];
        match tail.find(|c: char| !c.is_ascii_digit() && c != ';') {
            Some(end) if tail[end..].starts_with('m') => rest = &tail[end + 1..],
            _ => {
                out.push_str("\x1b[");
                rest = tail;
            }
        }
    }
    out + rest
}

/// How many characters a line has room for.
pub(crate) fn terminal(host: &Host) -> usize {
    host.var("COLUMNS")
        .and_then(|c| c.trim().parse().ok())
        .filter(|c| *c > 0)
        .unwrap_or(80)
}

/// `git column`: standard input in columns.
pub(crate) async fn column(host: &Host, config: &Config, args: &[String]) -> Res<i32> {
    use crate::args::{Unknown, parse, usage};
    let (command, rest) = match args.first().and_then(|a| a.strip_prefix("--command=")) {
        Some(command) => (Some(command), &args[1..]),
        None => (None, args),
    };
    let given = parse(
        "column",
        "command= mode? raw-mode= width= indent= nl= padding=",
        rest,
        Unknown::Error,
    )?;
    if !given.args.is_empty() {
        return Err(usage("column", ""));
    }
    if given.has("command") {
        return Err(GitError::fatal("--command must be the first argument"));
    }
    let padding = given.number("padding")?.unwrap_or(1);
    if padding < 0 {
        return Err(GitError::fatal("--padding must be non-negative"));
    }
    let mut columns = match command {
        Some(command) => Columns::configured(config, command)?,
        None => Columns {
            on: false,
            ..Columns::default()
        },
    };
    if given.has("mode") {
        columns.on = true;
        if let Some(mode) = given.value("mode") {
            columns.set(mode).map_err(|e| GitError::error(129, e))?;
        }
    } else if given.flag("mode") == Some(false) {
        columns.on = false;
    }
    let input = host.read_stdin().await?;
    let text = String::from_utf8_lossy(&input);
    let items: Vec<String> = text.lines().map(str::to_string).collect();
    let end = given
        .value("nl")
        .map(|n| n.to_string())
        .unwrap_or("\n".into());
    let frame = Frame {
        width: match given.number("width")? {
            Some(width) if width > 0 => width as usize,
            _ => terminal(host) - 1,
        },
        indent: given.value("indent").unwrap_or(""),
        end: &end,
        padding: padding as usize,
    };
    host.out(columns.show(&items, &frame)).await?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(mode: &str, width: usize) -> String {
        let mut columns = Columns::default();
        columns.set(mode).unwrap();
        let items: Vec<String> = [
            "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
        ]
        .map(String::from)
        .to_vec();
        columns.show(
            &items,
            &Frame {
                width,
                indent: "",
                end: "\n",
                padding: 1,
            },
        )
    }

    #[test]
    fn layouts() {
        assert_eq!(
            show("column", 19),
            "one    seven\ntwo    eight\nthree  nine\nfour   ten\nfive   eleven\nsix\n"
        );
        assert_eq!(
            show("row", 19),
            "one    two\nthree  four\nfive   six\nseven  eight\nnine   ten\neleven\n"
        );
        assert_eq!(
            show("column dense", 19),
            "one   five  nine\ntwo   six   ten\nthree seven eleven\nfour  eight\n"
        );
        assert_eq!(show("never", 19).lines().count(), 11);
        assert_eq!(show("column", 0).lines().count(), 11);
        assert!(Columns::default().set("wide").is_err());
    }
}

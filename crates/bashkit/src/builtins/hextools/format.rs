//! Bounded integer, byte, and offset format units for hexdump -e.
use super::{BudgetedString, ExecutionBudget, Result, od_spaces};

pub(super) struct Format {
    units: Vec<Unit>,
    block: usize,
}

struct Unit {
    count: usize,
    size: usize,
    prefix: String,
    suffix: String,
    conversion: char,
    width: usize,
    zero: bool,
    address: bool,
}

fn number(s: &mut &str) -> Option<usize> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    let value = s[..n].parse().ok()?;
    *s = &s[n..];
    Some(value)
}

impl Format {
    pub(super) fn parse(mut s: &str) -> Option<Self> {
        let mut units = Vec::new();
        let mut block = 0;
        while !s.trim_start().is_empty() {
            s = s.trim_start();
            let (spec, rest) = s.split_once('"')?;
            let (fmt, tail) = rest.split_once('"')?;
            s = tail;
            let (count, size) = spec.split_once('/').unwrap_or((spec, ""));
            let count = match count.trim() {
                "" => 1,
                n => n.parse::<usize>().ok()?,
            };
            if !(1..=4096).contains(&count) || units.len() >= 128 {
                return None;
            }
            let mut decoded = String::new();
            let mut chars = fmt.chars();
            while let Some(c) = chars.next() {
                decoded.push(if c == '\\' {
                    match chars.next()? {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '\\' => '\\',
                        _ => return None,
                    }
                } else {
                    c
                });
            }
            let (prefix, mut field) = decoded.split_once('%').unwrap_or((&decoded, ""));
            let zero = field.starts_with('0');
            let width = number(&mut field).unwrap_or(0);
            let address = field.starts_with("_a");
            if address {
                field = &field[2..];
            }
            let conversion = if !decoded.contains('%') {
                '\0'
            } else if field.starts_with("_p") {
                field = &field[2..];
                'p'
            } else {
                let c = field.chars().next()?;
                if !matches!(c, 'd' | 'i' | 'u' | 'o' | 'x' | 'X' | 'c') {
                    return None;
                }
                field = &field[1..];
                c
            };
            if width > 1024 || field.contains('%') {
                return None;
            }
            let size = if address || conversion == '\0' {
                if !size.trim().is_empty()
                    || count != 1
                    || (address && !matches!(conversion, 'x' | 'd' | 'o'))
                {
                    return None;
                }
                0
            } else {
                let byte = matches!(conversion, 'c' | 'p');
                let size = match size.trim() {
                    "" if byte => 1,
                    "" => 4,
                    n => n.parse().ok()?,
                };
                if !matches!(size, 1 | 2 | 4 | 8) || (byte && size != 1) {
                    return None;
                }
                size
            };
            block += count * size;
            if block > 65536 {
                return None;
            }
            units.push(Unit {
                count,
                size,
                prefix: prefix.into(),
                suffix: field.into(),
                conversion,
                width,
                zero,
                address,
            });
        }
        (block > 0).then_some(Self { units, block })
    }

    pub(super) fn dump(
        &self,
        data: &[u8],
        offset: usize,
        verbose: bool,
        budget: Option<&ExecutionBudget>,
    ) -> Result<String> {
        let mut out = BudgetedString::new(budget)?;
        let mut last = None;
        let mut repeated = false;
        for (i, row) in data.chunks(self.block).enumerate() {
            if let Some(b) = budget {
                b.consume_work(row.len() as u64)?;
            }
            if !verbose && last == Some(row) {
                if !repeated {
                    out.try_push_str("*\n")?;
                }
                repeated = true;
                continue;
            }
            last = Some(row);
            repeated = false;
            let mut pos = 0;
            for unit in &self.units {
                if let Some(b) = budget {
                    b.consume_work(unit.count as u64)?;
                }
                for j in 0..unit.count {
                    out.try_push_str(&unit.prefix)?;
                    if unit.address {
                        unit.write(&mut out, (offset + i * self.block + pos) as u64)?;
                    } else if unit.size > 0 {
                        if pos < row.len() {
                            let n = unit.size.min(row.len() - pos);
                            let mut bytes = [0; 8];
                            bytes[..n].copy_from_slice(&row[pos..pos + n]);
                            unit.write(&mut out, u64::from_le_bytes(bytes))?;
                        } else {
                            od_spaces(&mut out, unit.width)?;
                        }
                        pos += unit.size;
                    }
                    let suffix = if j > 0 && j + 1 == unit.count {
                        unit.suffix.trim_end_matches([' ', '\t'])
                    } else {
                        &unit.suffix
                    };
                    out.try_push_str(suffix)?;
                }
            }
        }
        Ok(out.into_inner())
    }
}

impl Unit {
    fn write(&self, out: &mut BudgetedString, value: u64) -> Result<()> {
        let width = self.width;
        let text = match (self.conversion, self.zero) {
            ('x', true) => format!("{value:0width$x}"),
            ('x', false) => format!("{value:width$x}"),
            ('X', true) => format!("{value:0width$X}"),
            ('X', false) => format!("{value:width$X}"),
            ('o', true) => format!("{value:0width$o}"),
            ('o', false) => format!("{value:width$o}"),
            ('p' | 'c', _) => {
                let c = if self.conversion == 'p' && !(32..127).contains(&value) {
                    '.'
                } else {
                    value as u8 as char
                };
                format!("{c:>width$}")
            }
            ('d' | 'i', _) if !self.address => {
                let shift = 64 - 8 * self.size;
                let signed = ((value << shift) as i64) >> shift;
                if self.zero {
                    format!("{signed:0width$}")
                } else {
                    format!("{signed:width$}")
                }
            }
            (_, true) => format!("{value:0width$}"),
            (_, false) => format!("{value:width$}"),
        };
        out.try_push_str(&text)?;
        Ok(())
    }
}

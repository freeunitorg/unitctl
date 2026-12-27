use crate::UnitctlError;
use clap::ValueEnum;
use colored_json::ColorMode;
use serde::Serialize;
use serde_json::Value;
use std::io::{self, stdout, Write};

#[derive(ValueEnum, Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum OutputFormat {
    Json,
    #[value(id = "json-pretty")]
    JsonPretty,
    /// One "path: value" line for each value, for grep and for reading.
    Text,
}

impl OutputFormat {
    /// Writes one document to stdout, ended by a newline, so that the
    /// answers of several servers (-s twice) are one per line.  A reader
    /// that closes the pipe early, as "head" does, ends the output quietly.
    pub fn write_to_stdout<T>(&self, object: &T) -> Result<(), UnitctlError>
    where
        T: ?Sized + Serialize,
    {
        let value =
            serde_json::to_value(object).map_err(|e| UnitctlError::SerializationError { message: e.to_string() })?;
        match self.write(&mut stdout().lock(), &value) {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            other => other.map_err(|source| UnitctlError::IoError { source }),
        }
    }

    fn write(&self, out: &mut impl Write, value: &Value) -> io::Result<()> {
        let no_color = std::env::var_os("NO_COLOR").is_some();
        match (self, no_color) {
            (OutputFormat::Json, _) => serde_json::to_writer(&mut *out, value)?,
            (OutputFormat::JsonPretty, true) => serde_json::to_writer_pretty(&mut *out, value)?,
            (OutputFormat::JsonPretty, false) => {
                let mode = ColorMode::Auto(colored_json::Output::StdOut);
                colored_json::write_colored_json_with_mode(value, &mut *out, mode)?
            }
            (OutputFormat::Text, _) => {
                let mut lines = String::new();
                text_lines(&mut lines, "", value);
                out.write_all(lines.as_bytes())?;
                return out.flush();
            }
        }
        out.write_all(b"\n")?;
        out.flush()
    }
}

/// Writes "path: value" for each value under `value`: members joined with
/// ".", array items as "[n]", strings without quotes.  An empty object or
/// array is written as "{}" or "[]", so it is not lost.
fn text_lines(lines: &mut String, path: &str, value: &Value) {
    let line = |lines: &mut String, text: &str| {
        if path.is_empty() {
            lines.push_str(text);
        } else {
            lines.push_str(&format!("{}: {}", path, text));
        }
        lines.push('\n');
    };
    match value {
        Value::Object(members) if !members.is_empty() => {
            for (name, member) in members {
                let name = if name.chars().any(char::is_control) {
                    Value::from(name.as_str()).to_string()
                } else {
                    name.clone()
                };
                let name = if path.is_empty() {
                    name
                } else {
                    format!("{}.{}", path, name)
                };
                text_lines(lines, &name, member);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, item) in items.iter().enumerate() {
                text_lines(lines, &format!("{}[{}]", path, index), item);
            }
        }
        Value::Object(_) => line(lines, "{}"),
        Value::Array(_) => line(lines, "[]"),
        // Control characters would reach the terminal; JSON escapes them.
        Value::String(text) if text.chars().any(char::is_control) => {
            line(lines, &Value::from(text.as_str()).to_string())
        }
        Value::String(text) => line(lines, text),
        other => line(lines, &other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(format: OutputFormat, value: Value) -> String {
        let mut out = Vec::new();
        format.write(&mut out, &value).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_control_character_in_a_key_does_not_reach_the_terminal() {
        let text = written(OutputFormat::Text, serde_json::json!({ "a\nb": { "\u{1b}[2J": 1 } }));
        assert_eq!(text, "\"a\\nb\".\"\\u001b[2J\": 1\n");
    }

    #[test]
    fn each_document_ends_with_a_newline() {
        let value = serde_json::json!({"requests": {"total": 7}});
        assert_eq!(
            written(OutputFormat::Json, value.clone()),
            "{\"requests\":{\"total\":7}}\n"
        );
        std::env::set_var("NO_COLOR", "1");
        assert!(written(OutputFormat::JsonPretty, value).ends_with("}\n"));
    }

    #[test]
    fn text_is_one_line_for_each_value() {
        let value = serde_json::json!({
            "connections": {"accepted": 1, "active": 0},
            "applications": {},
            "listeners": [{"pass": "routes"}],
            "name": "wp\u{1b}[2J",
        });
        assert_eq!(
            written(OutputFormat::Text, value),
            "connections.accepted: 1\nconnections.active: 0\napplications: {}\nlisteners[0].pass: routes\nname: \"wp\\u001b[2J\"\n"
        );
    }
}

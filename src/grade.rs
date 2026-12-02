//! Graders. Versioned: results record GRADER_VERSION so scores can be re-derived or invalidated.
//! Lessons carried from the Study work: normalise `\boxed{\$694}` style answers before comparing,
//! and score numbers numerically, never by string equality.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const GRADER_VERSION: &str = "ib-graders/1";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Check {
    Exact {
        value: String,
    },
    Contains {
        value: String,
    },
    Number {
        value: f64,
        #[serde(default)]
        tol: f64,
    },
    /// Output (optionally fenced) must parse as a JSON object containing these keys.
    JsonKeys {
        keys: Vec<String>,
    },
    /// The model must emit a tool call with this name and JSON-object arguments containing these keys.
    ToolCall {
        name: String,
        #[serde(default)]
        arg_keys: Vec<String>,
    },
    /// Code (fenced python block or whole output) + `test` must exit 0 under `python`. Local execution: trust your task files.
    PythonExec {
        test: String,
    },
}

/// `skipped`: the check could not run (e.g. no Python for python_exec). A skipped check is neither a pass nor a fail and is not counted as expected.
pub struct Graded {
    pub pass: bool,
    pub detail: String,
    pub skipped: bool,
}
pub struct Output<'a> {
    pub text: &'a str,
    pub tool_calls: &'a [Value],
}

fn strip_fence(s: &str) -> String {
    if let Some(a) = s.find("```") {
        let rest = &s[a + 3..];
        let rest = rest.split_once('\n').map(|x| x.1).unwrap_or(rest);
        if let Some(b) = rest.find("```") {
            return rest[..b].to_string();
        }
    }
    s.to_string()
}

/// The answer number: inside the last `\boxed{}` if present, else the last number in the text.
pub fn extract_number(s: &str) -> Option<f64> {
    let scope = s
        .rfind("\\boxed{")
        .map(|i| {
            let t = &s[i + 7..];
            &t[..t.find('}').unwrap_or(t.len())]
        })
        .unwrap_or(s);
    let clean: String = scope
        .chars()
        .filter(|c| !matches!(c, '$' | ',' | '\\'))
        .collect();
    let (mut best, mut cur) = (None, String::new());
    let flush = |cur: &mut String, best: &mut Option<f64>| {
        if let Ok(x) = cur.trim_end_matches('.').parse::<f64>() {
            *best = Some(x);
        }
        cur.clear();
    };
    for c in clean.chars() {
        if c.is_ascii_digit() || (c == '.' && !cur.contains('.')) || (c == '-' && cur.is_empty()) {
            cur.push(c);
        } else {
            flush(&mut cur, &mut best);
        }
    }
    flush(&mut cur, &mut best);
    best
}

pub fn grade(check: &Check, o: &Output) -> Graded {
    let ok = |pass: bool, detail: &str| Graded {
        pass,
        detail: detail.to_string(),
        skipped: false,
    };
    match check {
        Check::Exact { value } => ok(o.text.trim() == value.trim(), "exact"),
        Check::Contains { value } => ok(o.text.contains(value.as_str()), "contains"),
        Check::Number { value, tol } => match extract_number(o.text) {
            Some(x) => Graded {
                pass: (x - value).abs() <= *tol,
                detail: format!("extracted {x}"),
                skipped: false,
            },
            None => ok(false, "no number found"),
        },
        Check::JsonKeys { keys } => match serde_json::from_str::<Value>(strip_fence(o.text).trim())
        {
            Ok(Value::Object(m)) => {
                let miss: Vec<_> = keys.iter().filter(|k| !m.contains_key(*k)).collect();
                Graded {
                    pass: miss.is_empty(),
                    detail: format!("missing keys {miss:?}"),
                    skipped: false,
                }
            }
            _ => ok(false, "not a JSON object"),
        },
        Check::ToolCall { name, arg_keys } => {
            let Some(c) = o.tool_calls.iter().find(|c| c["name"] == *name) else {
                return ok(false, "no matching tool call");
            };
            match serde_json::from_str::<Value>(c["arguments"].as_str().unwrap_or("")) {
                Ok(Value::Object(m)) => {
                    let miss: Vec<_> = arg_keys.iter().filter(|k| !m.contains_key(*k)).collect();
                    Graded {
                        pass: miss.is_empty(),
                        detail: format!("missing args {miss:?}"),
                        skipped: false,
                    }
                }
                _ => ok(false, "tool arguments are not a JSON object"),
            }
        }
        Check::PythonExec { test } => match crate::sandbox::run_python(&format!(
            "{}

{}
",
            strip_fence(o.text),
            test
        )) {
            crate::sandbox::Outcome::Passed => ok(true, "tests passed"),
            crate::sandbox::Outcome::Failed(e) => Graded {
                pass: false,
                detail: e,
                skipped: false,
            },
            crate::sandbox::Outcome::Skipped(why) => Graded {
                pass: false,
                detail: format!("skipped: {why}"),
                skipped: true,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boxed_dollar_is_graded_right() {
        assert_eq!(extract_number("so \\boxed{\\$694}"), Some(694.0));
    }
    #[test]
    fn commas_and_last_number() {
        assert_eq!(extract_number("1,234 then 5"), Some(5.0));
        assert_eq!(extract_number("answer: 1,234"), Some(1234.0));
        assert_eq!(extract_number("none"), None);
        assert_eq!(extract_number("-3.5."), Some(-3.5));
    }
    #[test]
    fn number_check() {
        let o = Output {
            text: "It is 323.",
            tool_calls: &[],
        };
        assert!(
            grade(
                &Check::Number {
                    value: 323.0,
                    tol: 0.0
                },
                &o
            )
            .pass
        );
        assert!(
            !grade(
                &Check::Number {
                    value: 324.0,
                    tol: 0.0
                },
                &o
            )
            .pass
        );
    }
    #[test]
    fn json_keys_with_fence() {
        let o = Output {
            text: "```json\n{\"a\":1,\"b\":2}\n```",
            tool_calls: &[],
        };
        assert!(
            grade(
                &Check::JsonKeys {
                    keys: vec!["a".into(), "b".into()]
                },
                &o
            )
            .pass
        );
        assert!(
            !grade(
                &Check::JsonKeys {
                    keys: vec!["c".into()]
                },
                &o
            )
            .pass
        );
    }
    #[test]
    fn tool_call_check() {
        let tc = [serde_json::json!({"name": "read_file", "arguments": "{\"path\":\"a\"}"})];
        let o = Output {
            text: "",
            tool_calls: &tc,
        };
        assert!(
            grade(
                &Check::ToolCall {
                    name: "read_file".into(),
                    arg_keys: vec!["path".into()]
                },
                &o
            )
            .pass
        );
        assert!(
            !grade(
                &Check::ToolCall {
                    name: "read_file".into(),
                    arg_keys: vec!["x".into()]
                },
                &o
            )
            .pass
        );
        assert!(
            !grade(
                &Check::ToolCall {
                    name: "other".into(),
                    arg_keys: vec![]
                },
                &o
            )
            .pass
        );
    }
}

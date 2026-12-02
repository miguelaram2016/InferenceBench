//! One streamed chat-completion event, reduced to the fields the runner uses.
//! Fast path: a typed, borrowing serde parse (no `Value` tree, strings borrowed from the event buffer when they have no escapes).
//! Fallback: the original generic `Value` extraction, used whenever a server sends a field with an unexpected type, so odd runtimes
//! behave exactly as before. Both produce the same `Parsed`, and a test pins them to each other.
use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::borrow::Cow;

/// Hostile or buggy servers can send absurd tool-call indices; anything at or above this is ignored instead of allocating.
pub const MAX_TOOL_INDEX: usize = 256;

/// Did this event carry generated output? Empty/null `tool_calls` (some servers put them in every delta) does NOT count, otherwise the
/// first-token and last-token timestamps land on role-only and finish events.
pub fn generated(p: &Parsed) -> bool {
    p.reasoning.is_some()
        || p.content.is_some()
        || p.tool_calls.as_ref().is_some_and(|t| !t.is_empty())
}

#[derive(Debug, Default, PartialEq)]
pub struct Tc<'a> {
    pub index: usize,
    pub id: Option<Cow<'a, str>>,
    pub name: Option<Cow<'a, str>>,
    pub arguments: Option<Cow<'a, str>>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Parsed<'a> {
    pub error: Option<Value>, // a NON-null `error` member => stream error (some gateways send "error": null on every chunk)
    pub usage: Option<Value>, // only when an object
    pub timings: Option<Value>, // only when an object
    pub has_choice: bool,
    pub reasoning: Option<Cow<'a, str>>, // non-empty reasoning_content (or reasoning when that key is absent)
    pub content: Option<Cow<'a, str>>,   // non-empty
    pub tool_calls: Option<Vec<Tc<'a>>>, // key present => Some (possibly empty)
    pub finish_reason: Option<Cow<'a, str>>,
}

/// string-or-null, borrowing from the input when the JSON string has no escapes; any other type is an error (=> generic fallback).
struct CowV;
impl<'de> serde::de::Visitor<'de> for CowV {
    type Value = Option<Cow<'de, str>>;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("string or null")
    }
    fn visit_borrowed_str<E>(self, v: &'de str) -> std::result::Result<Self::Value, E> {
        Ok(Some(Cow::Borrowed(v)))
    }
    fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E> {
        Ok(Some(Cow::Owned(v.to_owned())))
    }
    fn visit_string<E>(self, v: String) -> std::result::Result<Self::Value, E> {
        Ok(Some(Cow::Owned(v)))
    }
    fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
        Ok(None)
    }
}
fn cow<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<Cow<'de, str>>, D::Error> {
    d.deserialize_any(CowV)
}
fn dcow<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Option<Cow<'de, str>>>, D::Error> {
    cow(d).map(Some)
}

fn dbl<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
#[serde(bound(deserialize = "'de: 'a"))]
struct RawFn<'a> {
    #[serde(default, deserialize_with = "cow")]
    name: Option<Cow<'a, str>>,
    #[serde(default, deserialize_with = "cow")]
    arguments: Option<Cow<'a, str>>,
}
#[derive(Deserialize, Default)]
#[serde(bound(deserialize = "'de: 'a"))]
struct RawTc<'a> {
    #[serde(default)]
    index: Option<u64>,
    #[serde(default, deserialize_with = "cow")]
    id: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    function: Option<RawFn<'a>>,
}
#[derive(Deserialize, Default)]
#[serde(bound(deserialize = "'de: 'a"))]
struct RawDelta<'a> {
    #[serde(default, deserialize_with = "dcow")]
    reasoning_content: Option<Option<Cow<'a, str>>>,
    #[serde(default, deserialize_with = "dcow")]
    reasoning: Option<Option<Cow<'a, str>>>,
    #[serde(default, deserialize_with = "dcow")]
    content: Option<Option<Cow<'a, str>>>,
    #[serde(default, deserialize_with = "dbl")]
    tool_calls: Option<Option<Vec<RawTc<'a>>>>,
}
#[derive(Deserialize, Default)]
#[serde(bound(deserialize = "'de: 'a"))]
struct RawChoice<'a> {
    #[serde(default)]
    delta: Option<RawDelta<'a>>,
    #[serde(default, deserialize_with = "cow")]
    finish_reason: Option<Cow<'a, str>>,
}
#[derive(Deserialize, Default)]
#[serde(bound(deserialize = "'de: 'a"))]
struct RawChunk<'a> {
    #[serde(default, deserialize_with = "dbl")]
    error: Option<Option<Value>>,
    #[serde(default)]
    usage: Option<Value>,
    #[serde(default)]
    timings: Option<Value>,
    #[serde(default)]
    choices: Vec<RawChoice<'a>>,
}

fn nonempty<'a>(s: Option<Option<Cow<'a, str>>>) -> Option<Cow<'a, str>> {
    s.flatten().filter(|s| !s.is_empty())
}

fn typed(ev: &str) -> std::result::Result<Parsed<'_>, serde_json::Error> {
    let r: RawChunk = serde_json::from_str(ev)?;
    let mut p = Parsed {
        error: r.error.flatten().filter(|e| !e.is_null()),
        usage: r.usage.filter(Value::is_object),
        timings: r.timings.filter(Value::is_object),
        ..Default::default()
    };
    if let Some(c) = r.choices.into_iter().next() {
        p.has_choice = true;
        p.finish_reason = c.finish_reason;
        let d = c.delta.unwrap_or_default();
        // original: d.get("reasoning_content").or_else(|| d.get("reasoning")): the first KEY that exists wins, even if null/empty
        p.reasoning = match d.reasoning_content {
            Some(rc) => nonempty(Some(rc)),
            None => nonempty(d.reasoning),
        };
        p.content = nonempty(d.content);
        p.tool_calls = d.tool_calls.map(|t| {
            t.unwrap_or_default()
                .into_iter()
                .map(|t| {
                    let f = t.function.unwrap_or_default();
                    Tc {
                        index: t.index.unwrap_or(0) as usize,
                        id: t.id,
                        name: f.name,
                        arguments: f.arguments,
                    }
                })
                .collect()
        });
    }
    Ok(p)
}

fn text(v: &Value) -> Option<Cow<'static, str>> {
    v.as_str()
        .filter(|s| !s.is_empty())
        .map(|s| Cow::Owned(s.to_owned()))
}

/// The original generic extraction (kept as the compatibility fallback and as the reference for tests).
pub fn from_value(v: &Value) -> Parsed<'static> {
    let mut p = Parsed {
        error: v.get("error").filter(|e| !e.is_null()).cloned(),
        usage: v.get("usage").filter(|u| u.is_object()).cloned(),
        timings: v.get("timings").filter(|t| t.is_object()).cloned(),
        ..Default::default()
    };
    let Some(ch) = v.pointer("/choices/0") else {
        return p;
    };
    p.has_choice = true;
    let d = &ch["delta"];
    p.reasoning = d
        .get("reasoning_content")
        .or_else(|| d.get("reasoning"))
        .and_then(text);
    p.content = d.get("content").and_then(text);
    p.tool_calls = d.get("tool_calls").map(|t| {
        t.as_array()
            .map(|a| {
                a.iter()
                    .map(|tc| Tc {
                        index: tc["index"].as_u64().unwrap_or(0) as usize,
                        id: tc["id"].as_str().map(|s| Cow::Owned(s.to_owned())),
                        name: tc
                            .pointer("/function/name")
                            .and_then(Value::as_str)
                            .map(|s| Cow::Owned(s.to_owned())),
                        arguments: tc
                            .pointer("/function/arguments")
                            .and_then(Value::as_str)
                            .map(|s| Cow::Owned(s.to_owned())),
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    p.finish_reason = ch["finish_reason"]
        .as_str()
        .map(|s| Cow::Owned(s.to_owned()));
    p
}

/// Parse one event: typed fast path, generic fallback on any type surprise, error only if it is not JSON at all.
pub fn parse(ev: &str) -> Result<Parsed<'_>> {
    match typed(ev) {
        Ok(p) => Ok(p),
        Err(_) => {
            let v: Value = serde_json::from_str(ev).context("invalid SSE JSON")?;
            Ok(from_value(&v))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn both(ev: &str) -> (Parsed<'_>, Parsed<'static>) {
        (
            typed(ev).unwrap(),
            from_value(&serde_json::from_str(ev).unwrap()),
        )
    }
    #[test]
    fn typed_equals_generic_on_every_shape() {
        for ev in [
            r#"{"choices":[{"index":0,"delta":{"content":"hi \"there\" \u00e9"},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"think","content":""}}]}"#,
            r#"{"choices":[{"delta":{"reasoning":"alt"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":null,"reasoning":"alt"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"","reasoning":"alt"}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c1","function":{"name":"f","arguments":"{\"a\":"}},{"function":{"arguments":"1}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":null}}]}"#,
            r#"{"choices":[{"delta":{}, "finish_reason":"length"}]}"#,
            r#"{"choices":[{"finish_reason":"stop"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4,"prompt_tokens_details":{"cached_tokens":1}},"timings":{"predicted_per_second":9.5,"draft_n":4}}"#,
            r#"{"usage":null,"timings":5,"choices":[{"delta":{"content":"x"}}]}"#,
            r#"{"error":{"message":"boom"}}"#,
            r#"{"error":null}"#,
            r#"{"id":"m"}"#,
        ] {
            let (a, b) = both(ev);
            assert_eq!(a, b, "{ev}");
        }
    }
    #[test]
    fn unexpected_types_fall_back_instead_of_failing() {
        // non-string content (some runtimes send arrays/objects) must not turn into a parse error
        let ev = r#"{"choices":[{"delta":{"content":[{"type":"text","text":"a"}],"tool_calls":"nope"},"finish_reason":7}]}"#;
        assert!(typed(ev).is_err());
        let p = parse(ev).unwrap();
        assert!(p.content.is_none() && p.has_choice);
        assert!(parse("not json").is_err());
    }
    #[test]
    fn plain_strings_are_borrowed() {
        let ev = r#"{"choices":[{"delta":{"content":"plain"}}]}"#;
        assert!(matches!(
            typed(ev).unwrap().content,
            Some(Cow::Borrowed("plain"))
        ));
    }

    #[test]
    fn empty_or_null_tool_calls_are_not_generated_output() {
        for ev in [
            r#"{"choices":[{"delta":{"role":"assistant","tool_calls":null}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"stop","index":0}]}"#,
        ] {
            assert!(!generated(&parse(ev).unwrap()), "{ev}");
        }
        for ev in [
            r#"{"choices":[{"delta":{"content":"x"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"r"}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"f"}}]}}]}"#,
        ] {
            assert!(generated(&parse(ev).unwrap()), "{ev}");
        }
    }

    #[test]
    fn null_error_member_is_not_a_stream_error() {
        assert!(
            parse(r#"{"error":null,"choices":[{"delta":{"content":"x"}}]}"#)
                .unwrap()
                .error
                .is_none()
        );
        assert!(parse(r#"{"error":{"message":"boom"}}"#)
            .unwrap()
            .error
            .is_some());
        assert!(parse(r#"{"error":"boom"}"#).unwrap().error.is_some());
    }
}

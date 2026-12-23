//! `ui/stack_tokens.slint` is written by hand; this keeps it equal to the Stack UI copy.

use serde_json::Value;

// The badge multiplies every Stack UI measure by this.
const SCALE: f64 = 1.6;

fn named<'a>(list: &'a Value, name: &str) -> &'a Value {
    list.as_array()
        .expect("a token list")
        .iter()
        .find(|token| token["name"] == name)
        .unwrap_or_else(|| panic!("`{name}` is not in tokens.json"))
}

// Follows `{gray-950}` references down to the dark hex value.
fn dark_color<'a>(tokens: &'a Value, name: &str) -> &'a str {
    let value = &named(&tokens["color"]["tokens"], name)["value"];
    let text = value.as_str().or(value["dark"].as_str()).expect("a color");
    match text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
        Some(reference) => dark_color(tokens, reference),
        None => text,
    }
}

#[test]
fn slint_tokens_match_stack_ui() {
    let tokens: Value =
        serde_json::from_str(include_str!("../../ui/stack-ui/tokens.json")).unwrap();
    let slint = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ui/stack_tokens.slint"
    ))
    .expect("ui/stack_tokens.slint");

    let mut checked = 0;
    for line in slint.lines().map(str::trim) {
        if line.starts_with("//") || !line.contains("property") {
            continue;
        }
        // Any other shape would escape the comparison, so it fails.
        let (kind, name, value) = line
            .strip_prefix("out property <")
            .and_then(|l| l.strip_suffix(';'))
            .and_then(|l| l.split_once("> "))
            .and_then(|(kind, l)| l.split_once(": ").map(|(name, v)| (kind, name, v)))
            .unwrap_or_else(|| panic!("unreadable line: {line}"));
        let expected = match kind {
            "color" => dark_color(&tokens, name).to_string(),
            "length" => {
                let px = if let Some(style) = name.strip_suffix("-size") {
                    &text_style(&tokens, style)["fontSize"]
                } else {
                    &named(&tokens["radius"]["tokens"], name)["value"]
                };
                let px: f64 = px.as_str().unwrap().trim_end_matches("px").parse().unwrap();
                format!("{}px", (px * SCALE).round())
            }
            "int" => {
                let style = name.strip_suffix("-weight").expect("an int is a weight");
                text_style(&tokens, style)["fontWeight"].to_string()
            }
            other => panic!("unexpected type {other}: {line}"),
        };
        assert_eq!(value, expected, "{name}");
        checked += 1;
    }
    assert!(checked > 0, "no token found");
}

fn text_style<'a>(tokens: &'a Value, name: &str) -> &'a Value {
    tokens["type"]["groups"]
        .as_array()
        .expect("type groups")
        .iter()
        .flat_map(|group| group["styles"].as_array().expect("styles"))
        .find(|style| style["name"] == name)
        .unwrap_or_else(|| panic!("text style `{name}` is not in tokens.json"))
}

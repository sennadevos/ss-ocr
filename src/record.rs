//! Turning Mirage's JSON record into text and a short description.

use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Debug, Deserialize)]
struct TextBox {
    bbox: [f64; 4],
    string: String,
}

#[derive(Debug, Deserialize)]
struct Object {
    name: String,
}

/// The parts of the record this tool reads. The rest is left alone and only shown by `--json`.
#[derive(Debug, Default, Deserialize)]
pub struct Record {
    #[serde(default)]
    text: Vec<TextBox>,
    #[serde(default)]
    scene: Map<String, Value>,
    #[serde(default)]
    objects: Vec<Object>,
}

impl Record {
    pub fn from_value(value: Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(value)
    }

    /// Join the text boxes into lines, top to bottom, left to right.
    pub fn text(&self) -> String {
        let centre_y = |b: &TextBox| (b.bbox[1] + b.bbox[3]) / 2.0;
        let mut boxes: Vec<&TextBox> = self.text.iter().collect();
        boxes.sort_by(|a, b| centre_y(a).total_cmp(&centre_y(b)));

        let mut lines: Vec<Vec<&TextBox>> = Vec::new();
        for b in boxes {
            if let Some(prev) = lines.last().and_then(|line| line.last()) {
                let (py0, py1) = (prev.bbox[1], prev.bbox[3]);
                if (centre_y(b) - (py0 + py1) / 2.0).abs() < (py1 - py0) / 2.0 {
                    lines.last_mut().expect("just matched on it").push(b);
                    continue;
                }
            }
            lines.push(vec![b]);
        }

        lines
            .into_iter()
            .map(|mut line| {
                line.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
                line.iter().map(|b| b.string.as_str()).collect::<Vec<_>>().join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The scene attributes and the distinct object names, on one line.
    pub fn describe(&self) -> String {
        let scene = self
            .scene
            .iter()
            .map(|(k, v)| match v {
                Value::String(s) => format!("{k}: {s}"),
                other => format!("{k}: {other}"),
            })
            .collect::<Vec<_>>()
            .join(", ");

        let mut names: Vec<&str> = Vec::new();
        for o in &self.objects {
            if !names.contains(&o.name.as_str()) {
                names.push(&o.name);
            }
        }
        let objects = if names.is_empty() {
            String::new()
        } else {
            format!("objects: {}", names.join(", "))
        };

        [scene, objects]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(value: Value) -> Record {
        Record::from_value(value).unwrap()
    }

    #[test]
    fn boxes_on_one_line_are_joined_left_to_right() {
        let r = record(json!({"text": [
            {"bbox": [100, 10, 150, 30], "string": "world"},
            {"bbox": [10, 12, 90, 32], "string": "hello"},
            {"bbox": [10, 60, 90, 80], "string": "next line"},
        ]}));
        assert_eq!(r.text(), "hello world\nnext line");
    }

    #[test]
    fn lines_are_ordered_top_to_bottom() {
        let r = record(json!({"text": [
            {"bbox": [0, 100, 50, 120], "string": "second"},
            {"bbox": [0, 0, 50, 20], "string": "first"},
        ]}));
        assert_eq!(r.text(), "first\nsecond");
    }

    #[test]
    fn no_text_is_empty() {
        assert_eq!(record(json!({})).text(), "");
        assert_eq!(record(json!({"text": []})).text(), "");
    }

    #[test]
    fn description_keeps_scene_order_and_dedups_objects() {
        let r = record(json!({
            "scene": {"background": "dark blue", "style": "screenshot"},
            "objects": [{"name": "text"}, {"name": "text"}, {"name": "interface"}, {"name": "button"}, {"name": "text"}],
        }));
        assert_eq!(
            r.describe(),
            "background: dark blue, style: screenshot; objects: text, interface, button"
        );
    }

    #[test]
    fn description_skips_missing_parts() {
        assert_eq!(record(json!({})).describe(), "");
        assert_eq!(record(json!({"objects": [{"name": "x"}]})).describe(), "objects: x");
        assert_eq!(record(json!({"scene": {"a": "b"}})).describe(), "a: b");
    }
}

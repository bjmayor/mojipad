//! Jupyter notebooks (`.ipynb`) read for showing: cells, their sources and
//! outputs (text, errors, pictures).

use base64::Engine as _;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum CellKind {
    Markdown,
    Code,
    Raw,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Text(String),
    Error(String),
    /// A picture: "png", "jpeg", "gif", "svg"; its bytes.
    Image(&'static str, Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub kind: CellKind,
    pub source: String,
    pub count: Option<u64>,
    pub outputs: Vec<Output>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notebook {
    /// The code cells' language ("python").
    pub language: String,
    pub cells: Vec<Cell>,
}

/// A string or a list of strings (notebooks store text both ways).
fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

/// Without terminal colour codes.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' && it.peek() == Some(&'[') {
            it.next();
            for d in it.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn output(o: &Value) -> Option<Output> {
    match o.get("output_type")?.as_str()? {
        "stream" => Some(Output::Text(text(o.get("text")))),
        "error" => {
            let tb = o.get("traceback").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"));
            let msg = tb.filter(|t| !t.is_empty()).unwrap_or_else(|| format!("{}: {}", text(o.get("ename")), text(o.get("evalue"))));
            Some(Output::Error(strip_ansi(&msg)))
        }
        "execute_result" | "display_data" => {
            let data = o.get("data")?;
            for (mime, ext) in [("image/png", "png"), ("image/jpeg", "jpeg"), ("image/gif", "gif")] {
                if let Some(b) = data.get(mime) {
                    let b64: String = text(Some(b)).chars().filter(|c| !c.is_whitespace()).collect();
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                        return Some(Output::Image(ext, bytes));
                    }
                }
            }
            if let Some(svg) = data.get("image/svg+xml") {
                return Some(Output::Image("svg", text(Some(svg)).into_bytes()));
            }
            data.get("text/plain").map(|t| Output::Text(strip_ansi(&text(Some(t))))).or_else(|| data.get("text/markdown").map(|t| Output::Text(text(Some(t)))))
        }
        _ => None,
    }
}

/// Read a notebook (nbformat 4).
pub fn parse(json: &str) -> Result<Notebook, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let cells = v.get("cells").and_then(Value::as_array).ok_or("not a Jupyter notebook (no cells)")?;
    let meta = v.get("metadata");
    let language = meta
        .and_then(|m| m.pointer("/language_info/name").or_else(|| m.pointer("/kernelspec/language")))
        .and_then(Value::as_str)
        .unwrap_or("python")
        .to_string();
    let cells = cells
        .iter()
        .map(|c| {
            let kind = match c.get("cell_type").and_then(Value::as_str) {
                Some("markdown") => CellKind::Markdown,
                Some("code") => CellKind::Code,
                _ => CellKind::Raw,
            };
            Cell {
                kind,
                source: text(c.get("source")),
                count: c.get("execution_count").and_then(Value::as_u64),
                outputs: c.get("outputs").and_then(Value::as_array).map(|a| a.iter().filter_map(output).collect()).unwrap_or_default(),
            }
        })
        .collect();
    Ok(Notebook { language, cells })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cells_and_outputs() {
        let nb = r##"{
 "cells": [
  {"cell_type": "markdown", "metadata": {}, "source": ["# 标题\n", "Some *text*"]},
  {"cell_type": "code", "execution_count": 3, "metadata": {}, "source": "print('hi')\n1/0",
   "outputs": [
    {"output_type": "stream", "name": "stdout", "text": ["hi\n"]},
    {"output_type": "error", "ename": "ZeroDivisionError", "evalue": "division by zero", "traceback": ["\u001b[0;31mZeroDivisionError\u001b[0m: division by zero"]},
    {"output_type": "display_data", "data": {"image/png": "iVBORw0KGgo=\n", "text/plain": ["<Figure>"]}, "metadata": {}},
    {"output_type": "execute_result", "execution_count": 3, "data": {"text/plain": ["42"]}, "metadata": {}}
   ]}
 ],
 "metadata": {"language_info": {"name": "python"}},
 "nbformat": 4, "nbformat_minor": 5
}"##;
        let n = parse(nb).unwrap();
        assert_eq!(n.language, "python");
        assert_eq!(n.cells.len(), 2);
        assert_eq!(n.cells[0].kind, CellKind::Markdown);
        assert_eq!(n.cells[0].source, "# 标题\nSome *text*");
        let c = &n.cells[1];
        assert_eq!((c.kind.clone(), c.count), (CellKind::Code, Some(3)));
        assert_eq!(c.outputs[0], Output::Text("hi\n".into()));
        assert_eq!(c.outputs[1], Output::Error("ZeroDivisionError: division by zero".into()));
        assert_eq!(c.outputs[2], Output::Image("png", vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]));
        assert_eq!(c.outputs[3], Output::Text("42".into()));
        assert!(parse("{\"a\": 1}").is_err());
    }
}

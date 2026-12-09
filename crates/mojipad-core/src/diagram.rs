//! Drawings and mind maps, read for preview: Excalidraw scenes
//! (`.excalidraw`, JSON) and XMind maps (`.xmind`, a zip with `content.json`
//! or, from XMind 8, `content.xml`).

use std::io::Read as _;

use serde_json::Value;

// ---------------------------------------------------------------------------
// Excalidraw

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Rectangle,
    Ellipse,
    Diamond,
    Line,
    Arrow,
    Freedraw,
    Text,
    Image,
    Frame,
}

/// One element of a scene. Coordinates are scene pixels; `points` are
/// relative to `x`, `y`; `angle` is in radians around the center.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub id: String,
    pub shape: Shape,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub angle: f32,
    pub stroke: String,
    pub fill: String,
    /// "solid", "hachure", "cross-hatch", "zigzag".
    pub fill_style: String,
    pub stroke_width: f32,
    /// "solid", "dashed", "dotted".
    pub stroke_style: String,
    /// 0–1.
    pub opacity: f32,
    pub rounded: bool,
    pub points: Vec<(f32, f32)>,
    pub start_arrow: Option<String>,
    pub end_arrow: Option<String>,
    pub text: String,
    pub font_size: f32,
    /// 1/5 hand-drawn, 2 normal, 3 code.
    pub font_family: u32,
    /// "left", "center", "right".
    pub text_align: String,
    pub line_height: f32,
    /// Frame name.
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub elements: Vec<Element>,
    /// "#ffffff" or "" (none).
    pub background: String,
}

fn num(v: &Value, k: &str, d: f32) -> f32 {
    v.get(k).and_then(Value::as_f64).map_or(d, |x| x as f32)
}

fn text(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// Read an Excalidraw scene (or a clipboard / library payload with
/// `elements`).
pub fn excalidraw(json: &str) -> Result<Scene, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let list = v.get("elements").and_then(Value::as_array).ok_or("no \"elements\": not an Excalidraw file")?;
    let mut elements = Vec::new();
    for e in list {
        if e.get("isDeleted").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let shape = match e.get("type").and_then(Value::as_str).unwrap_or("") {
            "rectangle" => Shape::Rectangle,
            "ellipse" => Shape::Ellipse,
            "diamond" => Shape::Diamond,
            "line" => Shape::Line,
            "arrow" => Shape::Arrow,
            "freedraw" => Shape::Freedraw,
            "text" => Shape::Text,
            "image" => Shape::Image,
            "frame" | "magicframe" => Shape::Frame,
            _ => continue,
        };
        let points = e
            .get("points")
            .and_then(Value::as_array)
            .map(|ps| {
                ps.iter()
                    .filter_map(|p| {
                        let a = p.as_array()?;
                        Some((a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let arrow = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_string);
        elements.push(Element {
            id: text(e, "id"),
            shape,
            x: num(e, "x", 0.0),
            y: num(e, "y", 0.0),
            width: num(e, "width", 0.0),
            height: num(e, "height", 0.0),
            angle: num(e, "angle", 0.0),
            stroke: text(e, "strokeColor"),
            fill: text(e, "backgroundColor"),
            fill_style: text(e, "fillStyle"),
            stroke_width: num(e, "strokeWidth", 1.0),
            stroke_style: text(e, "strokeStyle"),
            opacity: num(e, "opacity", 100.0) / 100.0,
            rounded: e.get("roundness").is_some_and(|r| !r.is_null()),
            points,
            start_arrow: arrow("startArrowhead"),
            end_arrow: arrow("endArrowhead"),
            text: text(e, "text"),
            font_size: num(e, "fontSize", 20.0),
            font_family: e.get("fontFamily").and_then(Value::as_u64).unwrap_or(1) as u32,
            text_align: text(e, "textAlign"),
            line_height: num(e, "lineHeight", 1.25),
            name: text(e, "name"),
        });
    }
    let background = v.get("appState").map(|a| text(a, "viewBackgroundColor")).unwrap_or_default();
    Ok(Scene { elements, background })
}

impl Element {
    /// The axis-aligned bounds (min x, min y, max x, max y), ignoring rotation.
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        if self.points.is_empty() {
            return (self.x, self.y, self.x + self.width, self.y + self.height);
        }
        let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(px, py) in &self.points {
            b = (b.0.min(self.x + px), b.1.min(self.y + py), b.2.max(self.x + px), b.3.max(self.y + py));
        }
        b
    }
}

impl Scene {
    /// Bounds of everything, or `None` when empty.
    pub fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        self.elements.iter().map(Element::bounds).reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
    }
}

/// An Excalidraw color as RGBA (`#rgb`, `#rrggbb`, `#rrggbbaa`, a few
/// names); `None` for "transparent" or unknown.
pub fn color(s: &str) -> Option<u32> {
    let s = s.trim();
    let named = match s.to_ascii_lowercase().as_str() {
        "transparent" | "" => return None,
        "black" => Some(0x000000ff),
        "white" => Some(0xffffffff),
        "red" => Some(0xff0000ff),
        "green" => Some(0x008000ff),
        "blue" => Some(0x0000ffff),
        "gray" | "grey" => Some(0x808080ff),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let h = s.strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        3 => {
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some(((r * 17) << 24) | ((g * 17) << 16) | ((b * 17) << 8) | 0xff)
        }
        6 => Some((v << 8) | 0xff),
        8 => Some(v),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// XMind

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Topic {
    pub title: String,
    pub note: String,
    pub labels: Vec<String>,
    pub link: String,
    pub children: Vec<Topic>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sheet {
    pub title: String,
    pub root: Topic,
}

/// Read the sheets of an `.xmind` file.
pub fn xmind(bytes: &[u8]) -> Result<Vec<Sheet>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| format!("not an XMind file: {e}"))?;
    let mut read = |name: &str| -> Option<String> {
        let mut f = zip.by_name(name).ok()?;
        let mut s = String::new();
        f.read_to_string(&mut s).ok()?;
        Some(s)
    };
    if let Some(json) = read("content.json") {
        return xmind_json(&json);
    }
    if let Some(xml) = read("content.xml") {
        return xmind_xml(&xml);
    }
    Err("no content.json or content.xml: not an XMind file".into())
}

fn xmind_json(json: &str) -> Result<Vec<Sheet>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    fn topic(t: &Value) -> Topic {
        let children = t
            .get("children")
            .and_then(|c| c.get("attached"))
            .and_then(Value::as_array)
            .map(|a| a.iter().map(topic).collect())
            .unwrap_or_default();
        Topic {
            title: text(t, "title"),
            note: t.pointer("/notes/plain/content").and_then(Value::as_str).unwrap_or("").to_string(),
            labels: t.get("labels").and_then(Value::as_array).map(|a| a.iter().filter_map(|l| l.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            link: text(t, "href"),
            children,
        }
    }
    let sheets = v.as_array().ok_or("content.json isn't a list of sheets")?;
    Ok(sheets
        .iter()
        .filter_map(|s| Some(Sheet { title: text(s, "title"), root: topic(s.get("rootTopic")?) }))
        .collect())
}

fn xmind_xml(xml: &str) -> Result<Vec<Sheet>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    fn title(n: roxmltree::Node<'_, '_>) -> String {
        n.children().find(|c| c.tag_name().name() == "title").and_then(|t| t.text()).unwrap_or("").to_string()
    }
    fn topic(n: roxmltree::Node<'_, '_>) -> Topic {
        let mut children = Vec::new();
        if let Some(c) = n.children().find(|c| c.tag_name().name() == "children") {
            for topics in c.children().filter(|t| t.tag_name().name() == "topics" && t.attribute("type") == Some("attached")) {
                children.extend(topics.children().filter(|t| t.tag_name().name() == "topic").map(topic));
            }
        }
        let note = n
            .children()
            .find(|c| c.tag_name().name() == "notes")
            .and_then(|nt| nt.children().find(|c| c.tag_name().name() == "plain"))
            .map(|p| p.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect::<String>())
            .unwrap_or_default();
        let labels = n
            .children()
            .find(|c| c.tag_name().name() == "labels")
            .map(|l| l.children().filter_map(|c| c.text()).map(str::to_string).collect())
            .unwrap_or_default();
        let link = n.attributes().find(|a| a.name() == "href").map(|a| a.value().to_string()).unwrap_or_default();
        Topic { title: title(n), note, labels, link, children }
    }
    let sheets = doc
        .root_element()
        .children()
        .filter(|s| s.tag_name().name() == "sheet")
        .filter_map(|s| Some(Sheet { title: title(s), root: topic(s.children().find(|c| c.tag_name().name() == "topic")?) }))
        .collect();
    Ok(sheets)
}

impl Topic {
    /// The map as a Markdown outline.
    pub fn outline(&self) -> String {
        fn walk(t: &Topic, depth: usize, out: &mut String) {
            if depth == 0 {
                out.push_str("# ");
            } else {
                out.push_str(&"  ".repeat(depth - 1));
                out.push_str("- ");
            }
            out.push_str(&t.title.replace('\n', " "));
            out.push('\n');
            for c in &t.children {
                walk(c, depth + 1, out);
            }
        }
        let mut s = String::new();
        walk(self, 0, &mut s);
        s
    }
}

/// A placed topic of a mind map.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// Center.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub depth: usize,
    pub parent: Option<usize>,
    /// On the left of the root.
    pub left: bool,
    pub title: String,
}

const H_GAP: f32 = 48.0;
const V_GAP: f32 = 14.0;

/// Lay out a map XMind-style: the root in the middle, main topics split
/// between its right and left. `size` measures a title at a depth.
pub fn layout(root: &Topic, size: &dyn Fn(&str, usize) -> (f32, f32)) -> Vec<Node> {
    struct Sized<'a> {
        t: &'a Topic,
        w: f32,
        h: f32,
        /// Height of the subtree.
        span: f32,
        kids: Vec<Sized<'a>>,
    }
    fn measure<'a>(t: &'a Topic, depth: usize, size: &dyn Fn(&str, usize) -> (f32, f32)) -> Sized<'a> {
        let (w, h) = size(&t.title, depth);
        let kids: Vec<Sized> = t.children.iter().map(|c| measure(c, depth + 1, size)).collect();
        let kids_span = kids.iter().map(|k| k.span).sum::<f32>() + V_GAP * kids.len().saturating_sub(1) as f32;
        Sized { t, w, h, span: h.max(kids_span), kids }
    }
    #[allow(clippy::too_many_arguments)]
    fn place(s: &Sized, x: f32, y: f32, depth: usize, parent: Option<usize>, left: bool, out: &mut Vec<Node>) {
        let me = out.len();
        out.push(Node { x, y, width: s.w, height: s.h, depth, parent, left, title: s.t.title.clone() });
        place_kids(&s.kids.iter().collect::<Vec<_>>(), x, y, s.w, depth, me, left, out);
    }
    #[allow(clippy::too_many_arguments)]
    fn place_kids(kids: &[&Sized], x: f32, y: f32, w: f32, depth: usize, me: usize, left: bool, out: &mut Vec<Node>) {
        let total = kids.iter().map(|k| k.span).sum::<f32>() + V_GAP * kids.len().saturating_sub(1) as f32;
        let mut top = y - total / 2.0;
        for k in kids {
            let cx = if left { x - w / 2.0 - H_GAP - k.w / 2.0 } else { x + w / 2.0 + H_GAP + k.w / 2.0 };
            place(k, cx, top + k.span / 2.0, depth + 1, Some(me), left, out);
            top += k.span + V_GAP;
        }
    }
    let s = measure(root, 0, size);
    let mut out = vec![Node { x: 0.0, y: 0.0, width: s.w, height: s.h, depth: 0, parent: None, left: false, title: root.title.clone() }];
    // Balance the sides by subtree height, keeping order: right first.
    let total: f32 = s.kids.iter().map(|k| k.span).sum();
    let mut acc = 0.0;
    let mut split = s.kids.len();
    for (i, k) in s.kids.iter().enumerate() {
        if s.kids.len() > 2 && acc + k.span / 2.0 > total / 2.0 {
            split = i;
            break;
        }
        acc += k.span;
    }
    let right: Vec<&Sized> = s.kids[..split].iter().collect();
    let left: Vec<&Sized> = s.kids[split..].iter().collect();
    place_kids(&right, 0.0, 0.0, s.w, 0, 0, false, &mut out);
    place_kids(&left, 0.0, 0.0, s.w, 0, 0, true, &mut out);
    out
}


// ---------------------------------------------------------------------------
// Archify (architecture diagrams from typed JSON, rendered by its own CLI)

/// Diagram types Archify knew when this was written; an installed copy
/// adds its own from `schemas/`.
pub const ARCHIFY_TYPES: &[&str] = &["architecture", "workflow", "sequence", "dataflow", "lifecycle"];

/// Where Archify is installed as an agent skill (`ARCHIFY_HOME` first).
pub fn archify_home() -> Option<std::path::PathBuf> {
    let ok = |d: std::path::PathBuf| d.join("bin").join("archify.mjs").is_file().then_some(d);
    if let Some(d) = std::env::var_os("ARCHIFY_HOME").map(std::path::PathBuf::from).and_then(ok) {
        return Some(d);
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from)?;
    [".agents", ".claude", ".codex", ".cursor", ".gemini"].iter().find_map(|d| ok(home.join(d).join("skills").join("archify")))
}

/// The diagram types an installed Archify knows.
pub fn archify_types(home: Option<&std::path::Path>) -> Vec<String> {
    let mut t: Vec<String> = ARCHIFY_TYPES.iter().map(|s| s.to_string()).collect();
    if let Some(dir) = home.map(|h| h.join("schemas"))
        && let Ok(rd) = std::fs::read_dir(dir)
    {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(kind) = name.strip_suffix(".schema.json")
                && kind != "common"
                && !t.iter().any(|x| x == kind)
            {
                t.push(kind.to_string());
            }
        }
    }
    t
}

/// The Archify type of a file named `<name>.<type>.json`.
pub fn archify_type(path: &std::path::Path, types: &[String]) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    let stem = name.strip_suffix(".json")?;
    let kind = stem.rsplit_once('.')?.1;
    types.iter().find(|t| *t == kind).cloned()
}

/// Render `input` to `output` with the installed Archify (`node` runs it).
pub fn archify_render(home: &std::path::Path, node: &std::path::Path, kind: &str, input: &std::path::Path, output: &std::path::Path) -> Result<(), String> {
    let mut cmd = std::process::Command::new(node);
    cmd.arg(home.join("bin").join("archify.mjs")).arg("render").arg(kind).arg(input).arg(output);
    if let Some(dir) = input.parent() {
        cmd.current_dir(dir);
    }
    cmd.env("PATH", crate::servers::spawn_path(node));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() && output.is_file() {
        Ok(())
    } else {
        let mut msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if msg.is_empty() {
            msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
        Err(node_error(&msg).chars().take(1200).collect())
    }
}

/// The message of a Node.js error, without the source excerpt and stack.
fn node_error(stderr: &str) -> String {
    let Some(start) = stderr.lines().position(|l| l.starts_with("Error") || l.contains("Error: ")) else { return stderr.to_string() };
    stderr.lines().skip(start).take_while(|l| !l.trim_start().starts_with("at ")).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excalidraw_scene() {
        let json = r##"{"type":"excalidraw","version":2,"elements":[
          {"id":"a","type":"rectangle","x":10,"y":20,"width":100,"height":50,"angle":0,"strokeColor":"#1e1e1e","backgroundColor":"#ffc9c9","fillStyle":"solid","strokeWidth":2,"strokeStyle":"solid","opacity":100,"roundness":{"type":3},"isDeleted":false},
          {"id":"b","type":"arrow","x":110,"y":45,"width":90,"height":10,"points":[[0,0],[90,10]],"endArrowhead":"arrow","startArrowhead":null,"strokeColor":"#1971c2"},
          {"id":"c","type":"text","x":20,"y":30,"width":80,"height":25,"text":"Hello\nWorld","fontSize":20,"fontFamily":5,"textAlign":"center","lineHeight":1.25},
          {"id":"d","type":"ellipse","x":0,"y":0,"width":5,"height":5,"isDeleted":true},
          {"id":"e","type":"embeddable","x":0,"y":0}
        ],"appState":{"viewBackgroundColor":"#ffffff"},"files":{}}"##;
        let s = excalidraw(json).unwrap();
        assert_eq!(s.elements.len(), 3);
        assert_eq!(s.background, "#ffffff");
        let r = &s.elements[0];
        assert_eq!((r.shape, r.rounded, r.opacity, r.fill.as_str()), (Shape::Rectangle, true, 1.0, "#ffc9c9"));
        let a = &s.elements[1];
        assert_eq!((a.end_arrow.as_deref(), a.start_arrow.as_deref()), (Some("arrow"), None));
        assert_eq!(a.bounds(), (110.0, 45.0, 200.0, 55.0));
        assert_eq!(s.elements[2].text, "Hello\nWorld");
        assert_eq!(s.bounds(), Some((10.0, 20.0, 200.0, 70.0)));
        assert!(excalidraw("{}").is_err());
    }

    #[test]
    fn colors() {
        assert_eq!(color("#1e1e1e"), Some(0x1e1e1eff));
        assert_eq!(color("#fff"), Some(0xffffffff));
        assert_eq!(color("#11223380"), Some(0x11223380));
        assert_eq!(color("transparent"), None);
        assert_eq!(color("nonsense"), None);
    }

    fn zip_with(name: &str, body: &str) -> Vec<u8> {
        use std::io::Write as _;
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut z = zip::ZipWriter::new(&mut buf);
        z.start_file(name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
        z.write_all(body.as_bytes()).unwrap();
        z.finish().unwrap();
        buf.into_inner()
    }

    #[test]
    fn xmind_zen() {
        let json = r#"[{"id":"s","class":"sheet","title":"Plan","rootTopic":{"id":"r","title":"Trip","notes":{"plain":{"content":"summer"}},
            "children":{"attached":[{"title":"Day 1","labels":["fun"],"children":{"attached":[{"title":"Museum"}]}},{"title":"Day 2"}],"detached":[{"title":"floating"}]}}}]"#;
        let sheets = xmind(&zip_with("content.json", json)).unwrap();
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].title, "Plan");
        let r = &sheets[0].root;
        assert_eq!((r.title.as_str(), r.note.as_str(), r.children.len()), ("Trip", "summer", 2));
        assert_eq!(r.children[0].labels, ["fun"]);
        assert_eq!(r.outline(), "# Trip\n- Day 1\n  - Museum\n- Day 2\n");
    }

    #[test]
    fn xmind_8() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xmap-content xmlns="urn:xmind:xmap:xmlns:content:2.0" xmlns:xlink="http://www.w3.org/1999/xlink" version="2.0">
  <sheet id="s1"><topic id="t1"><title>中心主题</title>
    <children><topics type="attached">
      <topic id="t2" xlink:href="https://x.org"><title>分支一</title><notes><plain>备注</plain></notes></topic>
      <topic id="t3"><title>分支二</title><children><topics type="attached"><topic id="t4"><title>子</title></topic></topics></children></topic>
    </topics></children></topic><title>画布 1</title></sheet>
</xmap-content>"#;
        let sheets = xmind(&zip_with("content.xml", xml)).unwrap();
        let r = &sheets[0].root;
        assert_eq!(sheets[0].title, "画布 1");
        assert_eq!(r.title, "中心主题");
        assert_eq!(r.children[0].note, "备注");
        assert_eq!(r.children[0].link, "https://x.org");
        assert_eq!(r.children[1].children[0].title, "子");
        assert!(xmind(b"not a zip").is_err());
    }

    #[test]
    fn map_layout() {
        let t = |s: &str, kids: Vec<Topic>| Topic { title: s.into(), children: kids, ..Default::default() };
        let root = t("R", vec![t("A", vec![t("A1", vec![]), t("A2", vec![])]), t("B", vec![]), t("C", vec![]), t("D", vec![])]);
        let nodes = layout(&root, &|_, _| (40.0, 20.0));
        assert_eq!(nodes.len(), 7);
        assert_eq!((nodes[0].x, nodes[0].y), (0.0, 0.0));
        let by = |s: &str| nodes.iter().find(|n| n.title == s).unwrap();
        // A (with children) on the right, the rest balanced to the left.
        assert!(!by("A").left && by("A").x > 0.0);
        assert!(by("D").left && by("D").x < 0.0);
        // Children of A are right of A and don't overlap.
        assert!(by("A1").x > by("A").x && (by("A2").y - by("A1").y).abs() >= 20.0);
        assert_eq!(by("A1").parent, Some(nodes.iter().position(|n| n.title == "A").unwrap()));
        // A lone child is level with its parent.
        let one = layout(&t("R", vec![t("A", vec![])]), &|_, _| (40.0, 20.0));
        assert_eq!(one[1].y, 0.0);
    }

    #[test]
    fn archify_names() {
        let types = archify_types(None);
        let t = |p: &str| archify_type(std::path::Path::new(p), &types);
        assert_eq!(t("/x/agent-tool-call.workflow.json").as_deref(), Some("workflow"));
        assert_eq!(t("web-app.Architecture.json").as_deref(), Some("architecture"));
        assert_eq!(t("package.json"), None);
        assert_eq!(t("a.erd.json"), None);
    }

    /// With an installed Archify: `cargo test -p mojipad-core live_archify -- --ignored`
    #[test]
    #[ignore]
    fn live_archify() {
        let home = archify_home().expect("archify installed");
        let node = crate::servers::which("node").expect("node");
        let input = home.join("examples").join("agent-tool-call.workflow.json");
        let kind = archify_type(&input, &archify_types(Some(&home))).unwrap();
        let out = std::env::temp_dir().join("mojipad-live-archify.html");
        let _ = std::fs::remove_file(&out);
        archify_render(&home, &node, &kind, &input, &out).unwrap();
        assert!(std::fs::metadata(&out).unwrap().len() > 10_000);
        // A broken file reports why.
        let bad = std::env::temp_dir().join("bad.workflow.json");
        std::fs::write(&bad, "{\"nope\": 1}").unwrap();
        let err = archify_render(&home, &node, "workflow", &bad, &out).unwrap_err();
        println!("error shown to the user: {err}");
        assert!(err.starts_with("Error: workflow schema validation failed") && !err.contains(" at "), "{err}");
    }
}

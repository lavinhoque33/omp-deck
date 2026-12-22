//! Mermaid source to an SVG in the theme's colors. The result still goes through the SVG
//! validator: diagram text comes from the model.
use super::Palette;
use mermaid_rs_renderer::{
    LayoutConfig, ParseError, Theme, compute_layout,
    ir::{DiagramKind, Graph, NodeStyle},
    measure_svg_dimensions, parse_mermaid, parse_mermaid_strict, render_svg,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    str::FromStr,
};

const MAX_DIAGRAM: usize = 24 * 1024;
const INVALID: &str = "This is not a diagram Mermaid can read";

pub(super) struct Diagram {
    pub svg: String,
    /// Its natural width: a small diagram is not blown up to fill the message.
    pub width: f32,
}

pub(super) fn to_svg(source: &str, palette: Palette) -> Result<Diagram, &'static str> {
    if source.len() > MAX_DIAGRAM {
        return Err("Diagram is too large to preview");
    }
    // The layout code indexes and unwraps on input it did not expect.
    catch_unwind(AssertUnwindSafe(|| draw(source, palette))).map_err(|_| INVALID)?
}

fn draw(source: &str, palette: Palette) -> Result<Diagram, &'static str> {
    let mut graph = match parse_mermaid_strict(source) {
        Ok(parsed) => parsed.graph,
        // The check rejects sequence diagrams that declare only some participants.
        Err(ParseError::UnknownParticipant { .. }) => {
            parse_mermaid(source).map_err(|_| INVALID)?.graph
        }
        Err(_) => return Err(INVALID),
    };
    // A preview is a picture; its nodes open nothing.
    graph.node_links.clear();
    readable_labels(&mut graph);
    let theme = if themed(graph.kind) {
        theme(palette)
    } else {
        Theme::modern()
    };
    let layout = LayoutConfig {
        fast_text_metrics: true,
        ..Default::default()
    };
    let placed = compute_layout(&graph, &theme, &layout);
    Ok(Diagram {
        width: measure_svg_dimensions(&placed, &layout, None).width,
        svg: render_svg(&placed, &theme, &layout),
    })
}

/// Kinds whose drawing takes every color from the theme. The rest hold fixed dark ink, so they
/// keep the renderer's own white sheet.
fn themed(kind: DiagramKind) -> bool {
    matches!(
        kind,
        DiagramKind::Flowchart
            | DiagramKind::Class
            | DiagramKind::State
            | DiagramKind::Sequence
            | DiagramKind::ZenUML
            | DiagramKind::Er
            | DiagramKind::Pie
            | DiagramKind::Mindmap
            | DiagramKind::Journey
            | DiagramKind::Gantt
            | DiagramKind::GitGraph
            | DiagramKind::Block
            | DiagramKind::Kanban
    )
}

/// `style A fill:#fff` names no text color, and the theme's may not read on that fill.
fn readable_labels(graph: &mut Graph) {
    let fix = |style: &mut NodeStyle| {
        if style.text_color.is_none()
            && let Some(fill) = style
                .fill
                .as_deref()
                .and_then(|fill| svgtypes::Color::from_str(fill).ok())
            && fill.alpha > 127
        {
            style.text_color = Some(ink_on([fill.red, fill.green, fill.blue]).into());
        }
    };
    graph.class_defs.values_mut().for_each(fix);
    graph.node_styles.values_mut().for_each(fix);
}

fn ink_on([r, g, b]: [u8; 3]) -> &'static str {
    let light = u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114;
    if light > 140_000 {
        "#111111"
    } else {
        "#ffffff"
    }
}

fn hex(color: u32) -> String {
    format!("#{color:06x}")
}

fn channels(color: u32) -> [u8; 3] {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b]
}

/// `color` over `base`, as an opaque color.
fn mix(color: u32, base: u32, share: f32) -> String {
    let (over, under) = (channels(color), channels(base));
    let [r, g, b]: [u8; 3] = std::array::from_fn(|i| {
        (f32::from(over[i]) * share + f32::from(under[i]) * (1. - share)).round() as u8
    });
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn theme(p: Palette) -> Theme {
    let fg = || hex(p.fg);
    let line = || mix(p.muted, p.surface, 0.8);
    let edge = || mix(p.accent, p.surface, 0.6);
    let series = |i: usize| p.series[i % p.series.len()];
    // Branches and slices past the sixth color repeat it half as strong.
    let shade = |i: usize| {
        if i < p.series.len() {
            hex(series(i))
        } else {
            mix(series(i), p.surface, 0.55)
        }
    };
    Theme {
        font_family: "Inter".into(),
        font_size: 14.,
        primary_color: mix(p.accent, p.surface, 0.12),
        primary_text_color: fg(),
        primary_border_color: edge(),
        line_color: line(),
        secondary_color: mix(p.success, p.surface, 0.16),
        tertiary_color: hex(p.surface),
        edge_label_background: hex(p.surface),
        cluster_background: mix(p.muted, p.surface, 0.08),
        cluster_border: hex(p.border),
        background: "none".into(),
        sequence_actor_fill: mix(p.accent, p.surface, 0.12),
        sequence_actor_border: edge(),
        sequence_actor_line: hex(p.border),
        sequence_note_fill: mix(p.warning, p.surface, 0.16),
        sequence_note_border: mix(p.warning, p.surface, 0.6),
        sequence_activation_fill: mix(p.accent, p.surface, 0.3),
        sequence_activation_border: edge(),
        text_color: fg(),
        git_colors: std::array::from_fn(shade),
        git_inv_colors: std::array::from_fn(|_| fg()),
        git_branch_label_colors: std::array::from_fn(|i| ink_on(channels(series(i))).into()),
        git_commit_label_color: fg(),
        git_commit_label_background: hex(p.surface),
        git_tag_label_color: fg(),
        git_tag_label_background: mix(p.warning, p.surface, 0.2),
        git_tag_label_border: mix(p.warning, p.surface, 0.6),
        pie_colors: std::array::from_fn(shade),
        pie_title_text_size: 17.,
        pie_title_text_color: fg(),
        pie_section_text_size: 13.,
        pie_section_text_color: ink_on(channels(series(0))).into(),
        pie_legend_text_size: 13.,
        pie_legend_text_color: fg(),
        pie_stroke_color: hex(p.surface),
        pie_stroke_width: 2.,
        pie_outer_stroke_width: 0.,
        pie_outer_stroke_color: hex(p.border),
        pie_opacity: 1.,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::svg;

    const FLOW: &str = "graph TD\n  A[Start] -->|yes| B{Choice}\n  B --> C(Done)\n  \
        B -.-> D[(DB)]\n  subgraph s1 [Group]\n  C\n  D\n  end\n  \
        click A \"https://example.org\"\n  style C fill:#ffffff";
    const MIXED: &str = "sequenceDiagram\n  participant A as Alice\n  A->>B: Hello\n  \
        B-->>A: Hi\n  Note over A,B: note\n  loop every\n  A->>B: x\n  end";

    fn samples() -> Vec<(&'static str, &'static str)> {
        vec![
            ("flow", FLOW),
            ("sequence", MIXED),
            (
                "class",
                "classDiagram\n  Animal <|-- Duck\n  Animal : +int age\n  class Duck {\n    \
                 +String beak\n    +swim()\n  }",
            ),
            (
                "state",
                "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Busy: start\n  Busy --> [*]",
            ),
            (
                "er",
                "erDiagram\n  USER ||--o{ ORDER : places\n  USER {\n    int id PK\n    \
                 string name\n  }",
            ),
            (
                "pie",
                "pie title Pets\n  \"Dogs\" : 40\n  \"Cats\" : 35\n  \"Birds\" : 25",
            ),
            (
                "git",
                "gitGraph\n  commit\n  branch dev\n  checkout dev\n  commit\n  checkout main\n  \
                 merge dev tag: \"v1\"",
            ),
            (
                "mind",
                "mindmap\n  root((Deck))\n    Chat\n      Markdown\n    Terminal",
            ),
            (
                "gantt",
                "gantt\n  title Plan\n  dateFormat YYYY-MM-DD\n  section Core\n  \
                 Parse :done, a1, 2026-01-01, 4d\n  Draw :active, after a1, 5d",
            ),
            (
                "timeline",
                "timeline\n  title Releases\n  2025 : One : Two\n  2026 : Three",
            ),
            (
                "journey",
                "journey\n  title Day\n  section Work\n    Code: 5: Me\n    Review: 3: Me, You",
            ),
            (
                "quadrant",
                "quadrantChart\n  title Reach\n  x-axis Low --> High\n  y-axis Few --> Many\n  \
                 A: [0.3, 0.6]\n  B: [0.7, 0.2]",
            ),
            (
                "xy",
                "xychart-beta\n  title \"Sales\"\n  x-axis [jan, feb, mar]\n  \
                 y-axis \"Units\" 0 --> 10\n  bar [3, 6, 9]\n  line [2, 5, 8]",
            ),
        ]
    }

    #[test]
    fn every_diagram_passes_the_svg_validator() {
        let palette = Palette::current();
        for (name, source) in samples() {
            let diagram = to_svg(source, palette).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(diagram.width > 20., "{name}");
            if let Err(e) = svg::render(&diagram.svg, palette) {
                panic!("{name}: {e}\n{}", diagram.svg);
            }
        }
    }

    #[test]
    fn links_are_dropped_and_labels_read_on_their_fill() {
        let svg = to_svg(FLOW, Palette::current()).unwrap().svg;
        assert!(!svg.contains("example.org"));
        assert!(svg.contains("#111111"));
    }

    #[test]
    fn invalid_and_oversized_sources_report_a_reason() {
        let palette = Palette::current();
        assert!(to_svg("not a diagram at all", palette).is_err());
        assert!(to_svg("", palette).is_err());
        assert!(to_svg(&"graph TD\nA-->B\n".repeat(4000), palette).is_err());
    }
}

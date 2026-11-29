//! omp ≥ 19.3 refuses to load an extension that imports any `@oh-my-pi/pi-tui/…` subpath or a
//! legacy-scope pi-tui (`@mariozechner/pi-tui`, `@earendil-works/pi-tui`), even inside a guarded
//! dynamic `import()`: the whole file fails and the session runs without live control. Every
//! extension OmpDeck ships must name none of them.

use std::fs;
use std::path::Path;

/// Module specifiers after `import`, `import(`, `from` and `require(`.
fn specifiers(src: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for kw in ["import", "from", "require"] {
        for (at, _) in src.match_indices(kw) {
            let before = src[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.') {
                continue;
            }
            let mut rest = src[at + kw.len()..].trim_start();
            if let Some(r) = rest.strip_prefix('(') {
                rest = r.trim_start();
            }
            let Some(quote) = rest
                .chars()
                .next()
                .filter(|c| matches!(c, '"' | '\'' | '`'))
            else {
                continue;
            };
            let body = &rest[1..];
            if let Some(end) = body.find(quote) {
                out.push(&body[..end]);
            }
        }
    }
    out
}

fn refused_by_omp(spec: &str) -> bool {
    spec.starts_with("@oh-my-pi/pi-tui/")
        || ["@mariozechner/pi-tui", "@earendil-works/pi-tui"]
            .iter()
            .any(|scope| spec == *scope || spec.starts_with(&format!("{scope}/")))
}

fn refused(src: &str) -> Vec<&str> {
    specifiers(src)
        .into_iter()
        .filter(|s| refused_by_omp(s))
        .collect()
}

#[test]
fn shipped_extensions_import_nothing_omp_refuses() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mut scanned = Vec::new();
    let mut bad = Vec::new();
    for entry in fs::read_dir(&dir).expect("assets dir") {
        let path = entry.expect("dir entry").path();
        if path.extension().is_none_or(|e| e != "ts") {
            continue;
        }
        let src = fs::read_to_string(&path).expect("read asset");
        for spec in refused(&src) {
            bad.push(format!("{}: {spec}", path.display()));
        }
        scanned.push(path.file_name().expect("file name").to_owned());
    }
    assert!(
        scanned.iter().any(|n| n == "ompdeck-ctl.ts"),
        "control extension not scanned: {scanned:?}"
    );
    assert!(
        bad.is_empty(),
        "imports omp ≥ 19.3 refuses:\n{}",
        bad.join("\n")
    );
}

#[test]
fn scanner_catches_every_import_form() {
    let src = r#"
        import { a } from "@oh-my-pi/pi-tui/a";
        import "@mariozechner/pi-tui";
        const b = await import( '@oh-my-pi/pi-tui/status-line/context-usage' );
        const c = require(`@earendil-works/pi-tui/c`);
        export { d } from "@oh-my-pi/pi-tui/d";
        import { ok } from "@oh-my-pi/pi-tui";
        const fine = await import("@oh-my-pi/pi-coding-agent/session/context-usage");
        // see `@oh-my-pi/pi-tui/overlays/advisor-config` (a comment, not an import)
    "#;
    let mut hits = refused(src);
    hits.sort_unstable();
    assert_eq!(
        hits,
        [
            "@earendil-works/pi-tui/c",
            "@mariozechner/pi-tui",
            "@oh-my-pi/pi-tui/a",
            "@oh-my-pi/pi-tui/d",
            "@oh-my-pi/pi-tui/status-line/context-usage",
        ]
    );
}

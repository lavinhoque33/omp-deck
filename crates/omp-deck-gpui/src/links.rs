//! Opening a link the user clicked in a text: session links show their session and file links
//! their file here, everything else goes to the desktop.

use crate::Deck;
use gpui::{App, Global, WeakEntity};

/// The deck that shows the sessions of clicked links.
struct Shown(WeakEntity<Deck>);

impl Global for Shown {}

pub(crate) fn attach(deck: WeakEntity<Deck>, cx: &mut App) {
    cx.set_global(Shown(deck));
}

/// Whether a click on `url` in text from an agent, a file or a page may open it.
pub(crate) fn opens(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://")
        || deck_core::links::session_of(url).is_some()
}

/// Whether `url` names a file here: `file:///p/x.rs`, or without a scheme as agents write it,
/// like `docs/guide.md` or `src/app.rs#L12`.
pub(crate) fn file(url: &str) -> bool {
    if url.starts_with("file:///") {
        return true;
    }
    let (path, _) = deck_core::source::place(url);
    // Another computer's share is never contacted for a click.
    let elsewhere = path.starts_with("//") || path.starts_with("\\\\");
    // `mailto:` and the like; `C:` is a drive.
    let scheme = path
        .split(['/', '\\', '?', '#'])
        .next()
        .and_then(|first| first.find(':'))
        .is_some_and(|colon| colon != 1);
    !path.is_empty() && !path.starts_with(['#', '?']) && !elsewhere && !scheme
}

pub(crate) fn open(url: &str, cx: &mut App) {
    let session = deck_core::links::session_of(url).map(str::to_owned);
    if session.is_none() && !file(url) {
        cx.open_url(url);
        return;
    }
    let Some(deck) = cx.try_global::<Shown>().map(|shown| shown.0.clone()) else {
        return;
    };
    let url = url.to_owned();
    // The click may come from inside an update of the deck.
    cx.defer(move |cx| {
        let _ = deck.update(cx, |deck, cx| {
            match session {
                Some(id) => deck.desktop.open_session_link(id),
                None => deck.desktop.show_file_link(&url),
            }
            cx.notify();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::{file, opens};

    #[test]
    fn a_name_without_a_scheme_is_a_file_here() {
        for url in [
            "docs/guide.md",
            "src/app.rs#L12",
            "src/app.rs:12",
            "/p/x.rs",
            "../x.rs",
            "C:\\p\\x.rs",
            "file:///p/x.rs",
        ] {
            assert!(file(url), "{url}");
        }
        for url in [
            "",
            "#usage",
            "?q=1",
            "//host/share/x",
            "\\\\host\\share\\x",
            "file://host/x",
            "https://example.com/x.rs",
            "mailto:me@example.com",
            "javascript:alert(1)",
            "skill://name",
        ] {
            assert!(!file(url), "{url}");
        }
        assert!(!opens("docs/guide.md"));
    }
}

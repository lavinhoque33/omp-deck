//! Protocol v1 is frozen (R5, `docs/notes/mobile-relay.md` "Protocol v1 freeze").
//!
//! Every shared vector file is pinned by the SHA-256 of its exact bytes. The generators
//! (`OMPDECK_WRITE_VECTORS=1`) and the regeneration checks catch an encoding change; this pin
//! catches a regenerated file that someone blessed. **Changing a hash here changes protocol v1**:
//! only do it for an additive change the freeze rules allow (new vectors for a feature-gated
//! variant, new reject cases), or together with a `PROTOCOL` / prologue / `/v2` decision, and
//! record it in the design doc.

use sha2::{Digest, Sha256};

const PINNED: &[(&str, &str)] = &[
    (
        "api-admin.json",
        "ca221afb9e354753add1e919090e610f7a388ba233d1cac98ac1afc1740744ba",
    ),
    (
        "api-android.json",
        "22d011acbb287ff6bfffe2cff3a1ed22764f7f7c08235041acac4a4d98b3017f",
    ),
    (
        "api-bookmarks.json",
        "a6a24653d795d920c7246a38cdfdfceeeeb9c4cf299db955c6592e8a8e6ac02e",
    ),
    (
        "api-editor-draft.json",
        "dfb0373e6005754366328de544bf2392cb236b8b7a8b7a5e3193510424c35fad",
    ),
    (
        "api-form-cards.json",
        "9829ff605f33fcd68034b9131099cbc64f308ae8467365665ad30c48804de14d",
    ),
    (
        "api-form.json",
        "698b04f4778364de272ce68b5e9b18b0c0c2caa0d48f25e429a8d1acee117337",
    ),
    (
        "api-live-audio.json",
        "767527b9402e30192a813b39c294f922112bcb4e678e22f3dad8c2844e9cdde9",
    ),
    (
        "api-mobile-parity.json",
        "81b81f67ef0dc7ffb23d04f20965a63c75bb761a300b5c6b5b0c813bd2a67d97",
    ),
    (
        "api-models.json",
        "d16806c7cff85a2bf34210283151e4e1cb7e7525a3896f555b7829b75e041478",
    ),
    (
        "api-ongoing.json",
        "f103394f89b478f75e14e952cc79f2f91d1e62c544400f79926507f2b776d738",
    ),
    (
        "api-progress.json",
        "4b9e0049cd3ac7a5d37328807c48b315dc3e70adc281de197baa79f2e79682a9",
    ),
    (
        "api-prose.json",
        "a1fabde364a0b5230c642bb0e5fe2f0f398575ac53c56e0c15c87f76a04af50a",
    ),
    (
        "api-push-answers.json",
        "00152b9f415c709ba9d23df29d4fffb6d79f2bf9bc8a3e84094c24994a89591a",
    ),
    (
        "api-recovery.json",
        "3ba002359355d3c4dd8ac3af0eaaf6c21803a769dbd03d9ec72e42deae8c64ef",
    ),
    (
        "api-review-marks.json",
        "89865396f16d7d2c7d19dff78a2885f1a8624885f4fe2917f3df7d447760a11b",
    ),
    (
        "api-review.json",
        "4eb89794b72c7b72a10de0e5e8544247b7067378ec22e272a80188574c8733ed",
    ),
    (
        "api-runs.json",
        "8821a49ab2c35737bb5c78ac2833e94f1c98ebf4d7dc9f1058c7d88cd4b9d29d",
    ),
    (
        "api-s4.json",
        "c2f61bf6eb1c7113b250fd891f81ff86f992e54df551c097d8ebeae47ebe1047",
    ),
    (
        "api-session-index.json",
        "90bede0c4ce52654034ae95a4f7b3402e04a8e4a85db111f9f8c15f052171826",
    ),
    (
        "api-team.json",
        "bb1758c78ddde95d70f349c0d43cfa8c0801e2bf2e057a40ceecf129c489d52a",
    ),
    (
        "api-treenav.json",
        "580ec7b03331355f8a16c690239ec5fd2213aea3099fe67dfc03f916f26af188",
    ),
    (
        "api-updates.json",
        "ab4cebb3b0409b68d1dd9e919a08f5a1121bdb4e1c51c09a9990a6e7d8d85a3e",
    ),
    (
        "api-v1.json",
        "461095267dd7e0ae605be1cc57c1b91bfd2d8e1cf7af9615b59578773e5c0197",
    ),
    (
        "api-workspace.json",
        "daf2526a52247308182c8bda5ee2b0d2ed95851a5a7caa01d056f4860e04ee65",
    ),
    (
        "cacophony-ik.json",
        "95f24bddaabfce40922ebe6f3a06e7b2a1b0e9cdd3c6c23b87654046ac529175",
    ),
    (
        "hello-v1.json",
        "013bb93428a3344ee1909c98b921fee83aae4dc117fa6a56c7dd9587f7025566",
    ),
    (
        "invite-v1.json",
        "9ff8b33ca0d83b6ac976aefc8dfb3d6507685d5134c5563e6109c7237568eb11",
    ),
    (
        "noise-v1.json",
        "7049a5e230e87bb3e8f7e3b1a4288bf85b4858fb594f261d2828cb1d598ce9fd",
    ),
    (
        "payload-v1.json",
        "fe1dd690b5aae846d4fd591ef280b3c439ac9895071d69eb856cddf617f732aa",
    ),
    (
        "relay-v1.json",
        "47e36ca4ea838a138a2a4f9848a66c043fd32648d4db43182a4ab4a486f82190",
    ),
];

fn vectors_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors")
}

#[test]
fn every_vector_file_matches_its_frozen_hash() {
    let mut changed = Vec::new();
    for (file, pinned) in PINNED {
        let bytes =
            std::fs::read(vectors_dir().join(file)).unwrap_or_else(|e| panic!("read {file}: {e}"));
        let actual: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if actual != *pinned {
            changed.push(format!("{file}: pinned {pinned}, now {actual}"));
        }
    }
    assert!(
        changed.is_empty(),
        "protocol v1 vectors changed (see this file's header before re-pinning):\n{}",
        changed.join("\n")
    );
}

/// A new vector file must be pinned too, or it could change unnoticed.
#[test]
fn every_vector_file_is_pinned() {
    let mut unpinned: Vec<String> = std::fs::read_dir(vectors_dir())
        .expect("read vectors dir")
        .filter_map(|e| {
            let name = e.expect("dir entry").file_name().into_string().ok()?;
            let json = name.ends_with(".json");
            (json && !PINNED.iter().any(|(f, _)| *f == name)).then_some(name)
        })
        .collect();
    unpinned.sort();
    assert!(unpinned.is_empty(), "unpinned vector files: {unpinned:?}");
}

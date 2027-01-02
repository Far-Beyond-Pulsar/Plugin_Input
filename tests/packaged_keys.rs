//! A player's keys in a packaged game: the mappings are read out of the pak,
//! the choice is written to the player's data folder, and the next run of the
//! game takes it from there. A test of its own, as the content is the whole
//! process's.

#![expect(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::path::Path;

use input_plugin::model::{ActionAsset, ActionRef, Asset, MappingAsset};
use input_plugin::runtime::driver::{Driver, Wanted};
use pulsar_content::{ContentKey, ContentRoot, PackSettings};
use pulsar_events::{EventHub, FlushPoint};

/// A game's content with one action, `Jump` on the space bar, packed.
fn package(root: &Path) {
    let jump = ActionAsset::new();
    let mut map = MappingAsset::new();
    let category = map.categories[0].id;
    map.add_entry(
        category,
        "Keyboard.Space",
        Some(ActionRef::new(jump.id.clone(), "input/Jump.inputaction")),
    );
    let files = BTreeMap::from([
        (
            "input/Jump.inputaction".to_string(),
            jump.to_text().into_bytes(),
        ),
        (
            "input/Game.inputmap".to_string(),
            map.to_text().into_bytes(),
        ),
    ]);
    let key = ContentKey([7; 32]);
    pulsar_content::write_pak_set(root, &files, key, PackSettings::DEV, &mut |_| {}, &|| false)
        .unwrap();
    pulsar_content::install_content_key(key);
}

/// One run of the game: a frame with the mapping at work, `play`, and the end
/// of the session. What `Jump` was bound to when it began.
fn run(content: &Path, data: &Path, play: impl FnOnce(&mut Driver)) -> Vec<String> {
    let hub = EventHub::new();
    let mut driver = Driver::new(Some(content.to_path_buf()), false);
    driver.keep_bindings_in(data);
    hub.flush(FlushPoint::AfterInput);
    let wanted = [Wanted {
        holder: 1,
        owner: 7,
        mapping: "input/Game.inputmap".into(),
        priority: 0,
    }];
    driver.frame(&hub, 0.016, &wanted);
    let bound = driver.keys(Some(7), "Jump");
    play(&mut driver);
    bound
}

#[test]
fn a_rebind_survives_a_restart_of_a_packaged_game() {
    let home = tempfile::tempdir().unwrap();
    let content = home.path().join("Game/Content");
    // Not made yet, as on a player's first run.
    let data = home.path().join("data/Game");
    std::fs::create_dir_all(&content).unwrap();
    package(&content);
    let packaged = ContentRoot::packaged(&content).unwrap();
    assert!(packaged.pak().is_some());
    packaged.install();
    assert!(!content.join("input").exists(), "only the pak has them");

    let first = run(&content, &data, |driver| {
        driver.bind("Jump", "Keyboard", "Keyboard.KeyJ").unwrap();
    });
    assert_eq!(first, ["Keyboard.Space"]);
    assert!(data.join("player_keys.json").is_file());
    assert_eq!(run(&content, &data, |_| {}), ["Keyboard.KeyJ"]);
}

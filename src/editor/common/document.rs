//! The input editors' document: [`ui_asset_editor::document`] with what is
//! the input editors' own.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use gpui::App;
use ui_asset_editor::document::{Kind, Text};

use crate::model::Asset;

pub use ui_asset_editor::document::Link;

/// The input editors' [`Kind`] of every input asset type.
pub struct Editors;

pub type Document<A> = ui_asset_editor::document::Document<Editors, A>;

pub type SaveBus = ui_asset_editor::document::SaveBus<Editors>;

impl<A: Asset> Kind<A> for Editors {
    const LOG_NAME: &'static str = "input";
    const START_OVER: &'static str = "Start over";

    fn shared_fields() -> &'static [&'static str] {
        A::SHARED_FIELDS
    }

    fn new_default() -> A {
        A::new_default()
    }

    fn parse(text: &str) -> Result<(A, Vec<String>), String> {
        A::parse(text)
    }

    fn to_text(asset: &A) -> String {
        asset.to_text()
    }

    fn stamp(asset: &mut A) -> bool {
        asset.stamp()
    }

    fn text(text: Text<'_>) -> String {
        match text {
            Text::NewDocument => format!("New {}", A::KIND),
            Text::Edit(label) => crate::names::shown(label),
            Text::Save => rust_i18n::t!("Input.Toolbar.Save").to_string(),
            Text::SaveTip => rust_i18n::t!("Input.Toolbar.SaveTip").to_string(),
            Text::RevertTip => rust_i18n::t!("Input.Toolbar.RevertTip").to_string(),
            Text::Undo => rust_i18n::t!("Input.Toolbar.Undo").to_string(),
            Text::UndoNamed(name) => {
                rust_i18n::t!("Input.Toolbar.UndoNamed", name = name).to_string()
            }
            Text::Redo => rust_i18n::t!("Input.Toolbar.Redo").to_string(),
            Text::RedoNamed(name) => {
                rust_i18n::t!("Input.Toolbar.RedoNamed", name = name).to_string()
            }
            Text::StatusUnreadable => rust_i18n::t!("Input.Status.Unreadable").to_string(),
            Text::StatusSaveFailed => rust_i18n::t!("Input.Status.SaveFailed").to_string(),
            Text::StatusUnsaved => rust_i18n::t!("Input.Status.Unsaved").to_string(),
            Text::StatusNotOnDisk => rust_i18n::t!("Input.Status.NotOnDisk").to_string(),
            Text::StatusReloaded => rust_i18n::t!("Input.Status.Reloaded").to_string(),
            Text::StatusSaved => rust_i18n::t!("Input.Status.Saved").to_string(),
            Text::BannerUnreadable(error) => {
                rust_i18n::t!("Input.Banner.Unreadable", error = error).to_string()
            }
            Text::StartOver => rust_i18n::t!("Input.Banner.StartOver").to_string(),
            Text::BannerSaveFailed(error) => {
                rust_i18n::t!("Input.Banner.SaveFailed", error = error).to_string()
            }
            Text::BannerRepaired(notes) => {
                rust_i18n::t!("Input.Banner.Repaired", notes = notes).to_string()
            }
            Text::Dismiss => rust_i18n::t!("Input.Banner.Dismiss").to_string(),
            Text::BannerChangedOnDisk => rust_i18n::t!("Input.Banner.ChangedOnDisk").to_string(),
            Text::KeepMine => rust_i18n::t!("Input.Banner.KeepMine").to_string(),
            Text::LoadTheirs => rust_i18n::t!("Input.Banner.LoadTheirs").to_string(),
            Text::CancelSave => rust_i18n::t!("Input.Banner.CancelSave").to_string(),
        }
    }

    fn saved(cx: &mut App) {
        SaveBus::announce(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Document, Editors};
    use crate::model::ActionAsset;
    use ui_asset_editor::document::{record, replay};

    /// A document whose file has been read.
    fn open<A: crate::model::Asset>(
        cx: &mut gpui::TestAppContext,
        path: std::path::PathBuf,
    ) -> gpui::Entity<Document<A>> {
        use gpui::AppContext as _;
        let doc = cx.new(|cx| Document::open(Some(path), cx));
        cx.run_until_parked();
        doc
    }

    #[gpui::test]
    fn a_missing_file_is_new_a_broken_one_is_protected_and_an_idless_one_is_stamped(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir =
            std::env::temp_dir().join(format!("input_plugin_doc_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let missing = open::<ActionAsset>(cx, dir.join("nope.inputaction"));
        assert!(missing.read_with(cx, |d, _| d.unreadable().is_none()));
        assert!(missing.read_with(cx, |d, _| d.can_save()));

        let broken = dir.join("broken.inputaction");
        std::fs::write(&broken, "{ definitely not json").unwrap();
        let doc = open::<ActionAsset>(cx, broken.clone());
        assert!(doc.read_with(cx, |d, _| d.unreadable().is_some()));
        assert!(
            !doc.read_with(cx, |d, _| d.can_save()),
            "must not overwrite a file it couldn't read"
        );
        assert_eq!(
            std::fs::read_to_string(&broken).unwrap(),
            "{ definitely not json"
        );

        // A file created from the template has no id; opening it writes one.
        let fresh = dir.join("fresh.inputaction");
        std::fs::write(&fresh, "").unwrap();
        let doc = open::<ActionAsset>(cx, fresh.clone());
        let on_disk = crate::model::peek_id(&std::fs::read_to_string(&fresh).unwrap());
        assert_eq!(
            on_disk.as_ref(),
            Some(&doc.read_with(cx, |d, _| d.asset().id.clone())),
            "the id is written when the file is opened"
        );
        assert!(
            !doc.read_with(cx, |d, _| d.is_dirty()),
            "stamping an id is not an unsaved change"
        );

        // Opening it again keeps the id.
        let again = open::<ActionAsset>(cx, fresh);
        assert_eq!(
            again.read_with(cx, |d, _| d.asset().id.clone()),
            doc.read_with(cx, |d, _| d.asset().id.clone())
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[gpui::test]
    fn nothing_edits_or_saves_a_document_still_being_read(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        let path =
            std::env::temp_dir().join(format!("input_loading_{}.inputaction", std::process::id()));
        std::fs::write(&path, "{ definitely not json").unwrap();
        let doc = cx.new(|cx| Document::<ActionAsset>::open(Some(path.clone()), cx));
        doc.update(cx, |d, cx| {
            assert!(d.is_loading() && !d.can_save());
            d.edit("threshold", None, cx, |a| a.actuation_threshold = 0.9);
            d.start_fresh(cx);
            d.save(cx);
            assert!(!d.is_dirty());
        });
        cx.run_until_parked();
        assert!(doc.read_with(cx, |d, _| d.unreadable().is_some() && !d.is_loading()));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ definitely not json"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn undo_keeps_what_others_changed() {
        let mut asset = ActionAsset::new();
        let before = asset.clone();
        asset.actuation_threshold = 0.9;
        let change = record::<Editors, _>(&before, &asset);
        // Someone else then edits another field.
        let mut theirs = asset.clone();
        theirs.description = "theirs".into();
        replay::<Editors, _>(&mut theirs, &change, true);
        assert_eq!(theirs.actuation_threshold, before.actuation_threshold);
        assert_eq!(theirs.description, "theirs", "their change stays");
        replay::<Editors, _>(&mut theirs, &change, false);
        assert_eq!(theirs.actuation_threshold, 0.9);
        assert_eq!(theirs.description, "theirs");
    }
}

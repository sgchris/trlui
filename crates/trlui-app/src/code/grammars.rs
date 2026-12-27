//! Corrections to the component's grammars. They hold for the whole app.

use gpui_component::highlighter::LanguageRegistry;

/// Call before anything is highlighted.
pub fn install() {
    let registry = LanguageRegistry::singleton();
    // Scala's comments are captured as `@spell @comment`, and only the first
    // capture counts, which has no colour.
    if let Some(mut scala) = registry.language("scala") {
        scala.highlights = scala
            .highlights
            .replace("@spell @comment", "@comment")
            .into();
        registry.register("scala", &scala);
    }
}

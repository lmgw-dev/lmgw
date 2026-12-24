//! The model catalog lives in the shared kit; only its session gate is lmgw's.

pub use lmgw_ui_kit::catalog::*;

/// Install the catalog (kit's `provide_model_catalog`, with this dashboard's
/// session gate; the first reader fetches it) and tell the kit's pickers that
/// this host has the dashboard's pages, at the root. Call once, in `App`.
pub fn provide_model_catalog() {
    lmgw_ui_kit::catalog::provide_model_catalog(crate::session::locked_signal());
    lmgw_ui_kit::widgets::model_picker::provide_dashboard_links(|path| Some(path.to_string()));
}

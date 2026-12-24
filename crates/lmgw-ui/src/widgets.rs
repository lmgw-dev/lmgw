//! Dashboard widgets. The generic ones (toasts, the custom select, modal,
//! form, popover, section, split, the row menu, the tool picker, the `/`
//! key, ...) live in `lmgw_ui_kit::widgets` and are re-exported here, so no
//! page import changes (`crate::widgets::tool_picker::…` included); what
//! stays is bound to the router, the shell or lmgw's own data.

pub use lmgw_ui_kit::widgets::*;

/// Leaving a page with unsaved edits asks first (the kit's guard, with this
/// router's path and navigation).
pub mod dirty_guard;
/// The document's title from the page shown: "<record> — <page> — lmgw".
pub mod doc_title;
/// The one filter row of a long list: search, facets, chips, the count.
pub mod filter_bar;
/// A file's fit over the graphics cards as badges: Min. cards, Free VRAM,
/// the experts in RAM (device-ledger design WP12).
pub mod fit_signals;
/// The image picker: a class-image or image-override field over the local
/// images of the class's engine.
pub mod image_picker;
/// The list pane of a list + detail page: header, search, keys, reveal,
/// the kept query and guarded navigation.
pub mod list_pane;
/// The machine check: whether this computer can run local models, and the
/// fix (machine-check design §4.4).
pub mod machine_check;
/// Find a model by its name, sized to the graphics card (find-a-model
/// design §5): the finder its hosts mount.
pub mod model_finder;
/// A list beside its detail, one pane at a time when narrow.
pub mod nav_split;
/// The frame every `.page` route renders through (head, one scroller, foot).
pub mod page;
/// The agent catalog's config form (agent-catalog §2.6, §6.3): a JSON-schema
/// subset rendered as controls, built out of the widgets in this module.
pub mod schema_form;
/// Tabs that are routes.
pub mod sub_nav;
/// Helpers on the table contract: group rows, the row menu, the "Showing
/// 10 of 55" line.
pub mod table;

pub use dirty_guard::DirtyGuardHost;
pub use doc_title::{provide_doc_title, use_doc_page, use_doc_record};
pub use filter_bar::{use_slash_focus, Facet, FacetSet, FilterBar};
pub use image_picker::{ImageClass, ImagePicker};
pub use machine_check::{MachineCard, MachineCheck};
pub use page::{Density, HeadBar, PageFrame, PageMode};
pub use sub_nav::{NavTab, SubNav, Tone};
pub use table::{GroupRow, MenuItem, RowMenu, ShowMore};

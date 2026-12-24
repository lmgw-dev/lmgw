mod api;
mod app;
mod backends_api;
mod bench_api;
mod catalog;
mod charts;
mod chat_host;
mod deployment;
mod dom_watch;
mod fmt;
mod frame;
mod gpu_download;
mod gpu_figures;
mod labels;
mod live;
mod model_ops;
mod ops_state;
mod pages;
mod panes;
mod prefs;
mod scope;
mod scroll_keep;
mod session;
mod session_cards;
mod shell;
mod test_host;
mod theme;
mod ui_scale;
mod url_state;
mod widgets;

fn main() {
    console_error_panic_hook::set_once();
    // Served from the gateway's root: no base; a `401 session_required` raises the login gate.
    lmgw_ui_kit::http::configure(lmgw_ui_kit::http::Config {
        base: String::new(),
        on_unauthorized: Some(session::lock),
    });
    // A session that ends under a page asks for the sign-in over it
    // (`session::SignInAgain`): the refusals say so.
    lmgw_ui_kit::http::sign_in_in_place("The session ended. Sign in again, then try again");
    // The boot skeleton (index.html) goes as the app takes its place.
    let doc = leptos::prelude::document();
    if let Some(el) = doc.get_element_by_id("boot-shell") {
        el.remove();
    }
    if let Some(html) = doc.document_element() {
        let _ = html.class_list().remove_1("boot-rail");
    }
    leptos::mount::mount_to_body(app::App);
}

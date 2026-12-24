//! Whether lmgw answers, as the requests to it find out: a hook the app shell
//! registers to say "lmgw is not answering" when a fetch fails, not only when
//! its live event stream drops.

use std::cell::RefCell;
use std::rc::Rc;

/// What a request to lmgw found out about lmgw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// lmgw answered (any status: a refusal is an answer).
    Answered,
    /// The request got no answer at all (a transport failure, not an abort).
    Failed,
}

type Hook = Rc<dyn Fn(Reach)>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

/// Call `f` after every request to lmgw itself (a path relative to lmgw, as
/// every kit helper takes one) with whether it was answered: [`Reach::Failed`]
/// when the transport got no answer, [`Reach::Answered`] for any answer,
/// whatever its status. A request the caller aborted reports nothing, and a
/// URL of another site never reaches this layer's report. One hook: a second
/// registration replaces the first. Without one, a request costs nothing more.
///
/// ```ignore
/// http::on_reachability(move |r| unreachable.set(r == http::Reach::Failed));
/// ```
pub fn on_reachability(f: impl Fn(Reach) + 'static) {
    HOOK.with(|h| *h.borrow_mut() = Some(Rc::new(f)));
}

/// Is `path` one of lmgw's own (relative to it), not another site's URL?
fn own(path: &str) -> bool {
    path.starts_with('/') && !path.starts_with("//")
}

/// Report what a request to `path` found; nothing for another site's URL or
/// when no hook is registered.
pub(crate) fn report(path: &str, r: Reach) {
    let Some(hook) = HOOK.with(|h| h.borrow().clone()) else {
        return;
    };
    if own(path) {
        hook(r);
    }
}

/// [`report`] for a transport's result: an answer, or a failure that is not
/// the caller's own abort.
pub(crate) fn report_result<T>(
    path: &str,
    signal: Option<&web_sys::AbortSignal>,
    res: &Result<T, String>,
) {
    if HOOK.with(|h| h.borrow().is_none()) {
        return;
    }
    match res {
        Ok(_) => report(path, Reach::Answered),
        Err(_) if !signal.is_some_and(web_sys::AbortSignal::aborted) => report(path, Reach::Failed),
        Err(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::Fake;
    use super::super::transport::{Http, Response};
    use super::*;
    use futures::executor::block_on;
    use serde_json::Value;

    #[test]
    fn requests_to_lmgw_report_whether_it_answered() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        on_reachability(move |r| log.borrow_mut().push(r));
        let http = Http::new(Fake::new(|req| match req.path.as_str() {
            "/down" => Err("Failed to fetch".into()),
            "/refused" => Ok(Response::whole(500, vec![], b"no".to_vec())),
            _ => Ok(Fake::json(200, "{}")),
        }));
        let _ = block_on(http.get::<Value>("/ok"));
        let _ = block_on(http.get::<Value>("/refused"));
        let _ = block_on(http.get::<Value>("/down"));
        // Another site's URL is never lmgw's reachability.
        let _ = block_on(http.get::<Value>("https://example.org/v1/models"));
        let _ = block_on(http.get::<Value>("//cdn.example/x"));
        assert_eq!(
            *seen.borrow(),
            vec![Reach::Answered, Reach::Answered, Reach::Failed]
        );

        // A second registration replaces the first.
        let second = Rc::new(RefCell::new(0));
        let n = second.clone();
        on_reachability(move |_| *n.borrow_mut() += 1);
        let _ = block_on(http.get::<Value>("/ok"));
        assert_eq!((seen.borrow().len(), *second.borrow()), (3, 1));
    }
}

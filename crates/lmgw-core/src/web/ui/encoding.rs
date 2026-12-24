//! Which bytes of a bundle file go out: the build's brotli copy beside it
//! (`<file>.br`, made at build time; nothing is compressed at run time) when
//! the request's `Accept-Encoding` takes `br`, else the file itself. A
//! bundle without `.br` files (every debug build, the dev loop) is served
//! exactly as before.

/// What [`choose`] picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Choice {
    /// Send the `.br` copy, with `Content-Encoding: br`.
    pub brotli: bool,
    /// The answer depends on `Accept-Encoding` (a `.br` copy exists), so it
    /// says `Vary: Accept-Encoding`.
    pub vary: bool,
}

/// The bytes to send for a request whose `Accept-Encoding` is `accept`, when
/// the file has a brotli copy (`has_brotli`) or not.
pub(super) fn choose(accept: Option<&str>, has_brotli: bool) -> Choice {
    Choice {
        brotli: has_brotli && takes_brotli(accept.unwrap_or("")),
        vary: has_brotli,
    }
}

/// Whether `accept` (an `Accept-Encoding` value) takes `br` with a weight
/// above zero: named itself, or through `*` when it is not named.
fn takes_brotli(accept: &str) -> bool {
    let mut star = None;
    for item in accept.split(',') {
        let mut parts = item.split(';');
        let coding = parts.next().unwrap_or("").trim();
        let q = parts
            .filter_map(|p| p.trim().strip_prefix("q=").or(p.trim().strip_prefix("Q=")))
            .next()
            .map_or(Some(1.0), |q| q.trim().parse::<f32>().ok());
        let takes = q.is_some_and(|q| q > 0.0);
        if coding.eq_ignore_ascii_case("br") {
            return takes;
        }
        if coding == "*" {
            star = Some(takes);
        }
    }
    star.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brotli_goes_out_only_when_taken_and_there() {
        let br = |accept: Option<&str>| choose(accept, true);
        assert!(br(Some("br")).brotli);
        assert!(br(Some("gzip, deflate, br")).brotli);
        assert!(br(Some("gzip, br;q=0.5")).brotli);
        assert!(br(Some("BR")).brotli);
        assert!(br(Some("gzip, *")).brotli);
        assert!(!br(Some("br;q=0")).brotli);
        assert!(!br(Some("br;q=0.0, gzip")).brotli);
        assert!(!br(Some("*, br;q=0")).brotli);
        assert!(!br(Some("gzip, deflate")).brotli);
        assert!(!br(Some("identity")).brotli);
        assert!(!br(Some("")).brotli);
        assert!(!br(None).brotli);
        assert!(br(None).vary, "a file with a brotli copy always varies");
        // No copy: the file itself, as it always was, and no Vary.
        assert_eq!(
            choose(Some("br"), false),
            Choice {
                brotli: false,
                vary: false
            }
        );
    }
}

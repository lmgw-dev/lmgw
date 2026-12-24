//! What a kept lab says about its size (labs-store design §1.5, §2.1): the
//! results head's "kept · 1 234 runs · 2 set runs · 2.1 MiB", its tooltip
//! split into text and files, and the words Clear asks with. The runs are
//! every run the lab keeps, its set runs' items' among them (§3.5). Pure,
//! so the counts read the same in every lab and the tests pin them.

use lmgw_api_types::lab_store::LabUsage;

use crate::fmt::{fmt_bytes, grouped};

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", grouped(n), if n == 1 { one } else { many })
}

/// " · 2 set runs" when the lab holds any, else nothing.
fn set_runs(u: &LabUsage) -> String {
    if u.batches == 0 {
        String::new()
    } else {
        format!(" · {}", plural(u.batches, "set run", "set runs"))
    }
}

/// The results head's note: "newest first · kept · 48 runs · 2 set runs ·
/// 21.4 KiB", and the files when the lab keeps any ("· 3 files · 4.1 MiB").
/// `None` before the usage was read: the size is not guessed.
pub(in crate::pages) fn kept_note(u: Option<&LabUsage>) -> String {
    match u {
        None => "newest first · kept".into(),
        Some(u) if u.artifact_files > 0 => format!(
            "newest first · kept · {}{} · {} · {}",
            plural(u.runs, "run", "runs"),
            set_runs(u),
            plural(u.artifact_files, "file", "files"),
            fmt_bytes(u.text_bytes + u.artifact_bytes)
        ),
        Some(u) => format!(
            "newest first · kept · {}{} · {}",
            plural(u.runs, "run", "runs"),
            set_runs(u),
            fmt_bytes(u.text_bytes + u.artifact_bytes)
        ),
    }
}

/// The note's tooltip: the size split into stored text and files, and the
/// orphan files when there are any.
pub(in crate::pages) fn kept_title(u: Option<&LabUsage>) -> String {
    let Some(u) = u else {
        return "Every group is kept on the server until it is deleted".into();
    };
    let mut out = format!(
        "{}{} · {} · {}\ntext {} (requests, answers, forms)\nfiles {} in {}",
        plural(u.groups, "group", "groups"),
        set_runs(u),
        plural(u.runs, "run", "runs"),
        plural(u.artifacts, "artifact", "artifacts"),
        fmt_bytes(u.text_bytes),
        fmt_bytes(u.artifact_bytes),
        plural(u.artifact_files, "file", "files"),
    );
    if u.orphan_files > 0 {
        out.push_str(&format!(
            "\n{} in the artifacts folder that no row names ({})",
            plural(u.orphan_files, "file", "files"),
            fmt_bytes(u.orphan_bytes)
        ));
    }
    out
}

/// What Clear's dialog says goes with a lab's history: the results the list
/// counts (`results`), then the runs, the set runs and the files that go
/// with them (the question sets stay).
pub(in crate::pages) fn clear_consequence(u: Option<&LabUsage>, results: usize) -> String {
    let n = results as u64;
    let lead = format!(
        "Its {} {} deleted on the server",
        plural(n, "result", "results"),
        if n == 1 { "is" } else { "are" }
    );
    let Some(u) = u else {
        return format!("{lead}.");
    };
    let mut parts = Vec::new();
    if u.runs > 0 {
        parts.push(plural(u.runs, "run", "runs"));
    }
    if u.batches > 0 {
        parts.push(plural(u.batches, "set run", "set runs"));
    }
    if u.artifact_files > 0 {
        parts.push(plural(u.artifact_files, "file", "files"));
    }
    let Some(last) = parts.pop() else {
        return format!("{lead}.");
    };
    let all = if parts.is_empty() {
        last
    } else {
        format!("{} and {last}", parts.join(", "))
    };
    if n == 0 {
        // Only set runs are kept: they are what goes.
        let one = u.batches == 0 && u.artifact_files == 0 && u.runs == 1;
        return format!(
            "{all} {} deleted on the server.",
            if one { "is" } else { "are" }
        );
    }
    format!(
        "{lead}, with {} {all}.",
        if n == 1 { "its" } else { "their" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmgw_api_types::lab_store::LabKind;

    fn usage(runs: u64, files: u64) -> LabUsage {
        LabUsage {
            lab: LabKind::Decision,
            groups: 3,
            batches: 0,
            runs,
            artifacts: files,
            artifact_files: files,
            text_bytes: 20_000,
            artifact_bytes: 1_400_000,
            orphan_files: 0,
            orphan_bytes: 0,
        }
    }

    #[test]
    fn the_note_counts_runs_and_the_whole_size() {
        assert_eq!(
            kept_note(Some(&usage(1234, 2))),
            "newest first · kept · 1\u{202F}234 runs · 2 files · 1.4 MiB"
        );
        assert_eq!(
            kept_note(Some(&usage(1, 0))),
            "newest first · kept · 1 run · 1.4 MiB"
        );
        assert_eq!(
            kept_note(Some(&usage(1, 1))),
            "newest first · kept · 1 run · 1 file · 1.4 MiB"
        );
        assert_eq!(kept_note(None), "newest first · kept");
        let mut u = usage(80, 0);
        u.batches = 2;
        assert_eq!(
            kept_note(Some(&u)),
            "newest first · kept · 80 runs · 2 set runs · 1.4 MiB"
        );
        assert!(kept_title(Some(&u)).starts_with("3 groups · 2 set runs · 80 runs"));
    }

    #[test]
    fn the_tooltip_splits_text_and_files_and_names_orphans() {
        let mut u = usage(6, 2);
        assert!(!kept_title(Some(&u)).contains("no row names"));
        u.orphan_files = 1;
        u.orphan_bytes = 512;
        let t = kept_title(Some(&u));
        assert!(t.contains("text 19.5 KiB"), "{t}");
        assert!(t.contains("files 1.3 MiB in 2 files"), "{t}");
        assert!(
            t.contains("1 file in the artifacts folder that no row names (512 B)"),
            "{t}"
        );
    }

    #[test]
    fn clear_names_the_results_then_what_goes_with_them() {
        assert_eq!(
            clear_consequence(Some(&usage(48, 2)), 9),
            "Its 9 results are deleted on the server, with their 48 runs and 2 files."
        );
        assert_eq!(
            clear_consequence(Some(&usage(1, 1)), 25),
            "Its 25 results are deleted on the server, with their 1 run and 1 file."
        );
        assert_eq!(
            clear_consequence(Some(&usage(1, 0)), 1),
            "Its 1 result is deleted on the server, with its 1 run."
        );
        assert_eq!(
            clear_consequence(Some(&usage(0, 0)), 2),
            "Its 2 results are deleted on the server."
        );
        assert_eq!(
            clear_consequence(None, 1),
            "Its 1 result is deleted on the server."
        );
        let mut u = usage(48, 2);
        u.batches = 1;
        assert_eq!(
            clear_consequence(Some(&u), 9),
            "Its 9 results are deleted on the server, with their 48 runs, 1 set run and 2 files."
        );
        u.artifact_files = 0;
        assert_eq!(
            clear_consequence(Some(&u), 0),
            "48 runs and 1 set run are deleted on the server."
        );
    }
}

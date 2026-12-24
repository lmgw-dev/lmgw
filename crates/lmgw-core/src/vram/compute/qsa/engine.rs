//! Which selection graph a row's llama-server builds for the indexer
//! ([`super`]), from what lmgw knows of its image: the engine and its
//! source, the build, the GPU backend. The paths differ by a gigabyte at a
//! long context (Qwen4-35B-A3B at 524,288 tokens, ubatch 512, one slot:
//! 22.5 MiB of row lists, 256 MiB of fused mask, about 1 GiB unfused), so
//! lmgw charges the smaller one only where the image is known to take it,
//! and otherwise the larger, saying so in the footprint's note.
//!
//! Read in the llama.cpp source (`src/models/qwen4exp.cpp`
//! `build_qsa_sel`, `src/llama-context.cpp` `resolve_fused_ops`):
//! - **Row lists** (`fused_kv_rows`, `ggml_internal_top_k_rows`) since b13156
//!   (d521ac526c, 2026-12-10), where flash attention is on and the cache is
//!   unified or has one slot, and the backend runs the op: ggml-cuda (and
//!   the CPU and Hexagon) at 442cadf, not ggml-vulkan, which has the
//!   attention over rows but not the custom op that builds them, so its
//!   probe falls back. `LLAMA_KV_ROWS_DISABLE` turns them off.
//! - **The fused top-k mask** (`ggml_top_k_mask`, `fused_top_k_mask`): in
//!   ggml-cuda since b11800 (d454a204ef), in ggml-vulkan since b12365
//!   (ae93877c8f); otherwise, and with row lists off.
//! - **Unfused**: a backend without the fused mask scatters the selection
//!   into a mask of `n_kv + n_sel` cells per token and copies `n_kv` of it
//!   out (`qwen4exp.cpp` 442cadf lines 1001–1054, the same at e6d624b and
//!   caa8191).
//!
//! The reserve graph's inputs, pooling, scoring and both mask paths are the
//! same at b11909 (caa8191), b12623 (e6d624b) and b13206 (442cadf): read at
//! each, `n_max` and `kpool_pad` alike. Builds before b11909 are not read
//! (b11329 to b11908 rebuilt the selection several times, and before b11329
//! the indexer scored every cell): lmgw charges them the unfused figure,
//! which is the largest of the three, and says that their graph is not read
//! yet. ik_llama.cpp builds a graph of its own ([`Path::Ik`]); a fork lmgw
//! cannot place is charged that, the largest figure lmgw has.

/// What lmgw knows of the llama-server a chat row runs, for its indexer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Engine {
    /// Nothing read of the image yet.
    #[default]
    NotRead,
    /// ggml-org llama.cpp, at build `build` (`None`: the image does not
    /// say), its GPU backend `backend`.
    LlamaCpp {
        build: Option<u64>,
        backend: Backend,
        /// The row's container sets `LLAMA_KV_ROWS_DISABLE`, which turns
        /// row lists off whatever its value.
        rows_off: bool,
    },
    /// ik_llama.cpp.
    Ik,
    /// Another source (a fork), whose builds are numbered its own way.
    Other,
}

/// The GPU backend an image was built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backend {
    Cuda,
    /// CUDA with row lists turned off (`LLAMA_KV_ROWS_DISABLE`).
    CudaNoRows,
    Vulkan,
    /// Known, and neither of those (ROCm, SYCL, Metal): not read here yet.
    Other,
    /// The image does not say.
    Unknown,
}

/// The selection graph lmgw charges ([`super::phases`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum Path {
    /// Row lists where flash attention is on and the cache is unified or
    /// has one slot, the fused mask otherwise.
    RowLists,
    /// The fused top-k mask over one stream's cells.
    Mask,
    /// The selection scattered into a mask without the fused op.
    #[default]
    Unfused,
    /// ik_llama.cpp's graph (`src/graphs/build_qwen4exp.cpp` at
    /// cc616943c, read 2026-12-12, not measured): the plain mask stays, and
    /// beside it an f32 bias input, a cut mask shared by the layers and each
    /// layer's own mask, all over one stream's cells for every batch token;
    /// its fused top-k (on by default, `-fidx`) materializes no scores.
    Ik,
}

/// How a footprint's note names path `p`, charged where lmgw does not know
/// the image's path: the unfused scatter is the largest of llama.cpp's
/// (an ik_llama.cpp image would take more, [`Path::Ik`]), ik_llama.cpp's the
/// largest lmgw has read.
pub(crate) fn charged(p: Path) -> &'static str {
    match p {
        Path::RowLists => "row lists",
        Path::Mask => "the fused top-k mask over the whole context",
        Path::Unfused => {
            "the unfused selection mask over the whole context, the largest of llama.cpp's \
             graphs (from the source, not measured)"
        }
        Path::Ik => {
            "ik_llama.cpp's masks over the whole context, the largest graph lmgw has read (from \
             its source, not measured)"
        }
    }
}

/// The first build with row lists (d521ac526c).
pub(crate) const ROW_LISTS: u64 = 13_156;
/// The oldest build whose graph lmgw has read (caa8191).
pub(crate) const OLDEST_READ: u64 = 11_909;
/// ggml-vulkan's fused top-k mask (ae93877c8f).
const VULKAN_MASK: u64 = 12_365;

impl Backend {
    fn without_rows(self) -> Self {
        match self {
            Self::Cuda => Self::CudaNoRows,
            other => other,
        }
    }
}

impl Engine {
    /// llama.cpp at `build` on `backend`, as an lmgw build of it labels it.
    pub fn llama_cpp(build: u64, backend: Backend) -> Self {
        Self::LlamaCpp {
            build: Some(build),
            backend,
            rows_off: false,
        }
    }

    /// This engine in a container whose environment sets
    /// `LLAMA_KV_ROWS_DISABLE` (`kv_rows_off`).
    pub(crate) fn rows_disabled(self, kv_rows_off: bool) -> Self {
        match self {
            Self::LlamaCpp { build, backend, .. } => Self::LlamaCpp {
                build,
                backend,
                rows_off: kv_rows_off,
            },
            other => other,
        }
    }

    /// The path lmgw charges, and why it may be larger than the one the
    /// image takes (`None` where lmgw knows the path).
    pub(crate) fn path(self) -> (Path, Option<String>) {
        let (build, backend) =
            match self {
                Self::NotRead => {
                    return (
                        Path::Unfused,
                        Some("what its image's llama-server builds was not read yet".into()),
                    )
                }
                Self::Ik => return (Path::Ik, None),
                Self::Other => return (
                    Path::Ik,
                    Some(
                        "its image is neither ggml-org llama.cpp nor ik_llama.cpp, whose graph \
                         lmgw does not know"
                            .into(),
                    ),
                ),
                Self::LlamaCpp {
                    build,
                    backend,
                    rows_off,
                } => (
                    build,
                    if rows_off {
                        backend.without_rows()
                    } else {
                        backend
                    },
                ),
            };
        let Some(b) = build else {
            return (
                Path::Unfused,
                Some("its image does not say which llama.cpp build it is".into()),
            );
        };
        if b < OLDEST_READ {
            return (
                Path::Unfused,
                Some(format!(
                    "its llama.cpp is b{b}, older than the oldest build lmgw has read the \
                     indexer's graph of (b{OLDEST_READ})"
                )),
            );
        }
        match backend {
            Backend::Cuda if b >= ROW_LISTS => (Path::RowLists, None),
            Backend::Cuda | Backend::CudaNoRows => (Path::Mask, None),
            Backend::Vulkan if b >= VULKAN_MASK => (Path::Mask, None),
            Backend::Vulkan => (Path::Unfused, None),
            Backend::Other => (
                Path::Unfused,
                Some(
                    "its image's GPU backend is not one lmgw has read the indexer's ops of".into(),
                ),
            ),
            Backend::Unknown => (
                Path::Unfused,
                Some("its image does not say which GPU backend it was built for".into()),
            ),
        }
    }

    /// What an image's labels say: lmgw's own builds carry `dev.lmgw.repo`
    /// and `dev.lmgw.backend`, llama.cpp's own Dockerfiles the OCI source
    /// and version (`b<N>`), which lmgw's builds set from the pool's count.
    pub(crate) fn of_labels(get: impl Fn(&str) -> Option<String>) -> Self {
        let repo = get("dev.lmgw.repo")
            .or_else(|| get("org.opencontainers.image.source"))
            .map(|r| r.trim().trim_end_matches(".git").to_ascii_lowercase());
        let Some(repo) = repo.filter(|r| !r.is_empty()) else {
            return Self::LlamaCpp {
                build: None,
                backend: Backend::Unknown,
                rows_off: false,
            };
        };
        if repo.contains("ik_llama") {
            return Self::Ik;
        }
        let path = repo.rsplit("github.com/").next().unwrap_or(&repo);
        if !matches!(path, "ggml-org/llama.cpp" | "ggerganov/llama.cpp") {
            return Self::Other;
        }
        let build = get("org.opencontainers.image.version")
            .and_then(|v| v.trim().strip_prefix('b').and_then(|n| n.parse().ok()));
        let backend = match get("dev.lmgw.backend").as_deref().map(str::trim) {
            Some("cuda") => Backend::Cuda,
            Some("vulkan") => Backend::Vulkan,
            Some("rocm") => Backend::Other,
            _ => Backend::Unknown,
        };
        Self::LlamaCpp {
            build,
            backend,
            rows_off: false,
        }
    }

    /// The native launcher's build (`b12244-cuda13`, `b12244-vulkan`): an
    /// official llama.cpp release.
    pub(crate) fn of_native(dir: &str) -> Self {
        let (tag, variant) = dir.split_once('-').unwrap_or((dir, ""));
        let build = tag.strip_prefix('b').and_then(|n| n.parse().ok());
        let backend = match variant {
            v if v.starts_with("cuda") => Backend::Cuda,
            "vulkan" => Backend::Vulkan,
            _ => Backend::Unknown,
        };
        Self::LlamaCpp {
            build,
            backend,
            rows_off: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(pairs: &[(&str, &str)]) -> Engine {
        Engine::of_labels(|k| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.to_string())
        })
    }

    /// The labels of lmgw's own builds (of 442cadf and e6d624b)
    /// and of llama.cpp's published image.
    #[test]
    fn the_labels_say_the_engine_build_and_backend() {
        let ours = |version, backend| {
            labels(&[
                ("dev.lmgw.repo", "https://github.com/ggml-org/llama.cpp"),
                ("dev.lmgw.backend", backend),
                ("org.opencontainers.image.version", version),
            ])
        };
        assert_eq!(ours("b13206", "cuda").path(), (Path::RowLists, None));
        assert_eq!(
            ours("b13206", "cuda").rows_disabled(true).path(),
            (Path::Mask, None)
        );
        assert_eq!(ours("b13156", "cuda").path().0, Path::RowLists);
        assert_eq!(ours("b13155", "cuda").path(), (Path::Mask, None));
        assert_eq!(ours("b12623", "cuda").path(), (Path::Mask, None));
        assert_eq!(ours("b13206", "vulkan").path(), (Path::Mask, None));
        assert_eq!(ours("b12364", "vulkan").path(), (Path::Unfused, None));
        let (path, why) = ours("b11908", "cuda").path();
        assert_eq!(path, Path::Unfused);
        assert!(why.unwrap().contains("b11909"));
        // llama.cpp's own image names its build, not its backend.
        let published = labels(&[
            (
                "org.opencontainers.image.source",
                "https://github.com/ggml-org/llama.cpp",
            ),
            ("org.opencontainers.image.version", "b12464"),
        ]);
        let (path, why) = published.path();
        assert_eq!(path, Path::Unfused);
        assert!(why.unwrap().contains("GPU backend"));
        // ik_llama.cpp numbers its builds its own way.
        let ik = labels(&[
            ("dev.lmgw.repo", "https://github.com/ikawrakow/ik_llama.cpp"),
            ("org.opencontainers.image.version", "b5200"),
        ]);
        assert_eq!(ik.path(), (Path::Ik, None));
        let fork = labels(&[("dev.lmgw.repo", "https://github.com/someone/llama.cpp")]);
        assert_eq!(fork.path().0, Path::Ik);
        assert!(fork.path().1.is_some());
        assert_eq!(labels(&[]).path().0, Path::Unfused);
        assert_eq!(Engine::NotRead.path().0, Path::Unfused);
    }

    #[test]
    fn a_native_build_is_an_official_release() {
        assert_eq!(Engine::of_native("b13206-cuda13").path().0, Path::RowLists);
        assert_eq!(Engine::of_native("b12244-cuda12").path().0, Path::Mask);
        assert_eq!(Engine::of_native("b13206-vulkan").path().0, Path::Mask);
        assert_eq!(Engine::of_native("b13206-cpu").path().0, Path::Unfused);
        assert_eq!(
            Engine::of_native("b13206-not-chosen-yet").path().0,
            Path::Unfused
        );
    }
}

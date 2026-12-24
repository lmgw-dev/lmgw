//! `lmgw-core`'s integration tests, folded into one binary.
//!
//! Cargo used to build each `tests/<name>.rs` file as its own binary, and
//! every one of them links the whole of `lmgw-core` (~450 MB in debug) — so a
//! one-line change to core relinked all 75 of them. Cargo auto-discovers
//! `tests/it/main.rs` as a single test target named `it`, so a core change
//! now links once instead of 75 times.
//!
//! Run one former file's tests with its module path, e.g.:
//!
//! ```sh
//! cargo test -p lmgw-core --test it vram_admission::
//! ```
//!
//! New test files go in as a new `mod <name>;` line below (alphabetical), with
//! the file at `tests/it/<name>.rs`.
//!
//! The one exception is `tests/trace_span.rs`, which installs a process-global
//! `tracing` subscriber and so needs a process of its own; see its header.

mod accounts;
mod common;
mod support;

// Windows' wrapping-key store and private files (Windows design §4.4, WP6).
#[cfg(windows)]
mod credential_manager;
#[cfg(windows)]
mod private_files_windows;

mod agent_stopped_rows;
mod agents_catalog;
// Real podman-shaped children, signals and modes.
#[cfg(unix)]
mod agents_container;
mod agents_ledger;
mod agents_ops_wire;
// Starts agents, which are not on Windows (Windows design §4.5): their
// private run dir is Unix's.
#[cfg(unix)]
mod agents_package;
mod agents_run_meters;
mod agents_run_responses;
mod agents_runs;
mod agents_script;
mod agents_self_view;
// Starts agents, which are not on Windows (Windows design §4.5): their
// private run dir is Unix's.
#[cfg(unix)]
mod agents_service;
// Starts agents, which are not on Windows (Windows design §4.5): their
// private run dir is Unix's.
#[cfg(unix)]
mod agents_service_wire;
mod agents_wire;
mod anthropic_beta;
mod anthropic_citations;
mod anthropic_compaction_scope;
mod anthropic_files_api_images;
mod anthropic_message_start;
mod anthropic_prompt_caching;
mod anthropic_request_id;
mod anthropic_server_tool_stream;
mod anthropic_thinking_blocks;
mod anthropic_thinking_off;
mod anthropic_thinking_scope;
mod anthropic_tool_result_documents;
mod anthropic_verbatim_blocks;
mod api_compat;
mod argv_flag_value;
mod audio_alignment;
mod audio_backend;
mod audio_catalog;
mod audio_catalog_live;
mod audio_catalog_pins;
mod audio_cloud_usage;
mod audio_engine_errors;
mod audio_expressive;
mod audio_lab_wire;
mod audio_languages;
mod audio_probes_live;
mod audio_residency_live;
mod audio_speech_chars;
mod audio_streaming;
mod audio_transcripts;
mod audio_voicedesign;
mod audio_voices_native;
mod audit;
mod aux_hoist;
mod aux_models;
mod aux_plan_batches;
mod aux_router;
mod backends;
mod backends_forge;
mod backends_git;
mod backends_ops;
mod backends_registry_live;
// Engine builds run on Linux only so far.
#[cfg(unix)]
mod backends_run;
mod backends_updates;
mod background_admission;
mod background_header;
mod bench;
mod bench_engine;
mod bench_lease;
mod billable_rows;
mod body_limit;
mod budget_floors;
mod candidate_alias_deferrals;
mod candidate_aliases;
mod candidate_routing;
mod capabilities_anthropic_blocks;
mod capabilities_cloud;
mod capabilities_local;
mod capabilities_notes;
mod capabilities_override;
mod capabilities_row_switches;
mod catalog_anthropic_beta;
mod catalog_fields;
mod catalog_modalities_refused;
mod catalog_timeout;
mod chat_actions;
mod chat_agent_live;
mod chat_approvals;
mod chat_archive;
mod chat_attach_hardening;
mod chat_attach_kinds;
mod chat_attachments;
mod chat_attachments_wire;
mod chat_events;
mod chat_export;
mod chat_feed;
mod chat_folders;
mod chat_golden;
mod chat_knowledge;
mod chat_live;
mod chat_live_reads;
mod chat_message_origin;
mod chat_model_title;
mod chat_notices_continue;
mod chat_ongoing;
mod chat_page_gone_scan;
mod chat_profiles;
mod chat_profiles_prompt;
mod chat_profiles_try;
mod chat_profiles_voice;
mod chat_rename;
mod chat_replay_shapes;
mod chat_repo_seam_scan;
mod chat_request_thread;
mod chat_row_on_aux_file;
mod chat_sampling;
mod chat_search;
mod chat_stt_settings;
mod chat_tab;
mod chat_temporary;
mod chat_thread_defaults;
mod chat_threads_wire;
mod chat_ttfb;
mod chat_turn_ends;
mod chat_turn_facts;
mod chat_turn_wire;
mod chat_variants;
mod chat_voice_audio_in;
mod chat_voice_dictation;
mod chat_voice_dictation_wire;
mod chat_voice_language;
mod chat_voice_language_rows;
mod chat_voice_language_turns;
mod chat_voice_reply_language;
mod chat_voice_resolve;
mod chat_voice_settings;
mod chat_voice_speak;
mod chat_voice_speak_ends;
mod chat_voice_speak_style;
mod chat_voice_speak_turns;
mod chat_voice_transcript;
mod chat_voice_warm_group;
mod chat_voice_writes;
mod client_hangup;
mod config_deployment;
mod config_hoisting;
mod config_mirrors_match;
mod count_compat;
mod create_clear;
mod dashboard_ops_wire;
mod decision_kind;
mod decision_lab;
mod decision_lab_wire;
mod decision_plan;
mod decision_prefix;
mod decision_probe;
mod dev_boot_prefix;
mod dev_models_dir;
mod device_chat;
mod device_face;
mod device_keys;
// Reads TCP_USER_TIMEOUT off its sockets.
#[cfg(target_os = "linux")]
mod device_listener;
mod device_pairing;
mod device_tls;
mod device_upgrade;
// The device CA's files are checked by mode and owner.
#[cfg(unix)]
mod devices_trust;
mod docling_serve;
mod docling_tasks;
mod docling_web;
mod docs_wire;
mod documents_convert;
mod documents_jobs;
mod documents_lab;
mod documents_layout_model;
mod documents_media;
mod documents_media_pictures;
mod documents_media_policy;
mod documents_model_calls;
mod documents_model_help;
mod documents_model_hold;
mod documents_model_ocr;
mod documents_model_policy;
mod documents_model_review;
mod documents_msg;
mod documents_pictures;
mod documents_pictures_clock;
mod documents_pictures_more;
mod documents_pictures_review;
mod documents_review;
mod documents_security_a;
mod documents_security_b;
mod documents_security_b_review;
mod documents_structure_jobs;
mod e2e_proxy;
mod egress_adapters;
mod egress_golden;
mod embeddings_params;
mod failed_start_words;
mod fallback_dry_run;
mod fallback_referrers;
mod fallback_renames;
mod fallback_saves;
mod field_refusals;
mod fresh_install;
mod gemini_signatures;
mod gguf_files_used_by;
mod gpu_contention;
mod hf_download;
mod hf_find;
mod hf_repo_marks;
mod hf_resume;
mod hold_for_people;
mod image_backend;
mod image_lab;
mod image_lab_wire;
mod image_live;
mod image_recipes;
mod ingress_roundtrip;
mod ingress_tool_results;
mod jobs;
mod key_answers_wire;
mod key_frames;
mod key_model_list;
mod key_policy;
mod key_set;
mod knowledge;
mod knowledge_hardening;
mod knowledge_limits;
mod knowledge_names;
mod knowledge_r3;
mod knowledge_wire;
mod kv_unified_disable;
mod lab_presets_media;
mod labs_batch;
mod labs_export;
mod labs_export_files;
mod labs_store;
mod ladder_models;
mod ladder_wire;
mod llama_facts;
// They state a Linux machine (sysfs, rpm, Podman) through the fake facts;
// Windows reads its own (`machine::windows_check`, tested in the crate).
#[cfg(unix)]
mod machine_check;
mod main_tls;
mod mcp_admin_plane;
// The servers' processes are read in /proc (`mcp_lifecycle`'s helpers).
#[cfg(target_os = "linux")]
mod mcp_call_wait;
#[cfg(target_os = "linux")]
mod mcp_groups;
mod mcp_host;
mod mcp_ingress;
// The servers' processes are read in /proc.
#[cfg(target_os = "linux")]
mod mcp_lifecycle;
mod mcp_live;
mod mcp_names;
mod mcp_reconcile;
mod mcp_redirect;
mod mcp_resources;
mod mcp_save_answers;
mod mcp_selfadmin;
mod mcp_selfadmin_audio;
mod mcp_servers_route;
mod mcp_stdio;
mod mcp_structured;
mod mcp_tasks;
mod media_ranges;
mod media_tools;
mod messages_compaction;
mod messages_context_management;
// Directory and file modes.
#[cfg(unix)]
mod migration_copy;
mod migrations;
mod mirror_no_nulls;
mod model_get;
mod model_licence;
mod model_runtime_overrides;
mod modelinfo_real_files;
mod models_endpoint;
mod models_full_wire;
mod models_notes_paths;
mod models_paging;
mod openai_platform;
mod openapi_coverage;
mod openapi_dashboard;
mod openapi_descriptions;
// The admin document shared within a test run (debug builds only).
#[cfg(debug_assertions)]
mod openapi_doc_cache;
mod openapi_headers;
mod openapi_live;
mod openapi_non_null;
mod openapi_ops;
mod openapi_responses;
mod openapi_structure;
mod openapi_v1;
mod openapi_v1_wire;
mod openrouter_catalog;
mod ops_container;
mod ops_downloads;
mod ops_dropped;
mod ops_lazy_mode;
mod ops_rows;
mod ops_saves;
mod ops_wire;
mod own_claim;
mod owner_keys;
mod plan_hub;
mod plan_lazy_table;
mod plan_pin;
mod platform_refusal;
mod platform_responses_wire;
mod platform_seals;
mod principal_gate;
mod pull_live;
mod quickdoc_docs_plane;
mod quickdoc_ingest;
mod quota_fallback;
mod realtime_audio_in;
mod realtime_barge;
mod realtime_barge_carry;
mod realtime_barge_reply;
mod realtime_barge_words;
mod realtime_batches;
mod realtime_calls;
mod realtime_calls_audio;
mod realtime_calls_close;
mod realtime_calls_events;
mod realtime_calls_net;
mod realtime_cancel;
mod realtime_cancel_retry;
mod realtime_chat_thread;
mod realtime_cloud_stages;
mod realtime_conversation;
mod realtime_cues;
mod realtime_expressive;
mod realtime_half_duplex;
mod realtime_heard;
mod realtime_key_scope;
mod realtime_liveness;
mod realtime_mcp_calls;
mod realtime_mcp_cancel;
mod realtime_mcp_history;
mod realtime_mcp_listing;
mod realtime_mcp_protocol;
mod realtime_mcp_routing;
mod realtime_mcp_sent;
mod realtime_mcp_spoken;
mod realtime_mcp_turns;
mod realtime_pending;
mod realtime_protocol;
mod realtime_render;
mod realtime_response;
mod realtime_semantic;
mod realtime_session;
mod realtime_settings;
mod realtime_speakable;
mod realtime_speech;
mod realtime_tts_hold;
mod realtime_tts_residency;
mod realtime_turn;
mod realtime_turn_corpus;
mod realtime_voice;
mod realtime_voice_check;
mod realtime_warm;
mod realtime_written;
mod reasoning_live;
mod reasoning_off_fit;
mod responses_api;
mod responses_key_ref;
mod responses_loop_failure;
mod responses_mcp_spec;
mod responses_native;
mod responses_wire;
mod route_golden;
mod route_walk;
mod router;
mod row_save_words;
mod runtime_argv;
// The private spec dir is checked by mode and owner.
#[cfg(unix)]
mod runtime_cdi;
mod runtime_descriptor;
mod runtime_engine_assets;
mod runtime_engine_view;
mod runtime_frames;
mod runtime_launcher;
mod runtime_launcher_native;
mod runtime_lifecycle;
mod runtime_llama_props;
mod runtime_ownership;
mod runtime_registry;
mod sandbox_walk;
mod self_admin_agents;
mod self_admin_audio;
mod self_admin_bench;
mod self_admin_builds;
mod self_admin_docs;
mod self_admin_profiles;
mod self_admin_usage;
mod self_admin_wire;
mod server_forwarded;
mod server_stop;
mod session_login;
mod settings_full_wire;
mod settings_mcp_wire;
mod split_footprint;
mod store_begin_scan;
mod store_feed_snapshots;
mod store_write_lock;
mod stream_silence;
mod stream_usage;
mod structured_output;
mod systemone;
mod tool_images;
mod tool_inventory;
mod transfers;
mod ui_brotli;
mod ui_cache;
mod ui_scripts;
mod update_notice;
mod upstream_redirect;
mod upstream_settle;
mod usage_fallback_price;
mod usage_gemini_thoughts;
mod usage_openai_cache_write;
mod usage_prices_count;
mod usage_service_tier;
mod usage_units;
mod usage_wire;
mod video_lab;
mod voice_lab;
mod vram_admission;
mod vram_chat_footprint;
mod vram_qwen4exp_footprint;
mod vram_split_gguf;
mod vram_wddm;
mod web_pages;
mod wire_compat;

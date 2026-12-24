//! Find a model by its name (find-a-model design WP4, §4, §10): the
//! regression set over recorded hub answers, `model_find` against a mock
//! hub, the walk's header reads against a mock hub and CDN, and an ignored
//! live check against the real one.

mod fixtures;
mod headers;
mod live;
mod op;
mod regression;

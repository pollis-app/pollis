//! Discord as a source (#1180): a server's structure from Discord's REST responses, which
//! the Discord relay passes along for a move's review. History moves through the relay into
//! the group's ingest records, never through a file.

pub mod snapshot;

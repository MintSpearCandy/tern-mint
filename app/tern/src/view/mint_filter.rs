//! Reservation for a future, opt-in, read-only RX observer. The previous
//! filter dialog and rail are retired. Keep the bounded decoder and helper
//! protocol under test without shipping a subscriber or a recording switch.
//! Neither this path nor the Workbench snapshot ever receives an input lease.
#![allow(dead_code)]

mod model;
mod reader;

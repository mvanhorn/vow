//! Type, effect, pattern, mutation and contract checking.

pub mod body;
pub mod builtins;
pub mod call;
pub mod check;
pub mod consts;
pub mod driver;
pub mod expr;
pub mod infer;
pub mod interfaces;
pub mod items;
pub mod lower;
pub mod pats;
pub mod record;
pub mod stmt;
pub mod ty;

pub use check::{check_program, file_diagnostics, item_diagnostics, to_locations};

//! The Vow IR: lowering from checked programs, reference counting, and the
//! reference interpreter.

pub mod fmt;
mod hash;
pub mod interp;
pub mod ir;
pub mod layout;
pub mod lower;
pub mod rc;
mod text_file;

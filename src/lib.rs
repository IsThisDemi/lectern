//! Lectern's engine: a compiled Typst document rebuilt as blocks of styled
//! text (paragraphs, headings, lists, tables, boxes, code, formulas laid out
//! in two dimensions), independent of any screen.

pub mod anchor;
pub mod color;
pub mod extract;
mod math;
pub mod model;
pub mod pagetext;

#[cfg(feature = "json")]
pub mod annotations;
#[cfg(feature = "json")]
pub mod json;

pub use extract::extract;

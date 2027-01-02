#![forbid(unsafe_code)]
//! Smart Patch core: deterministic NURBS geometry and constrained energy
//! minimisation with no UI or host dependencies.

pub mod analyze;
pub mod boundary;
pub mod demo;
pub mod energy;
pub mod fuzz;
pub mod math;
pub mod nurbs;
pub mod project;
pub mod refine;
pub mod render;
pub mod solver;
pub mod spec;
pub mod square;
pub mod loopfill;

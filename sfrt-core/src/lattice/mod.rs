//! Lattice 族（复现 MAAS SphereLattice）：SCP / AC / HCP。
pub mod scp_ac_hcp;

pub use scp_ac_hcp::{LatticePattern, generate_points, rotate_point};

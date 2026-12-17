//! Lattice 族（复现 MAAS SphereLattice）：SCP / AC / HCP + CVT3D（第二批）。
pub mod cvt;
pub mod scp_ac_hcp;

pub use cvt::generate_cvt;
pub use scp_ac_hcp::{generate_points, rotate_point, LatticePattern};

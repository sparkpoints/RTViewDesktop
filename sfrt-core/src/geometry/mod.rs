//! 几何基础设施：RoiLayers（每 Z 层布尔 mask 基座）+ SdfGrid（1mm 距离场，NACVT 用）。
pub mod layers;
pub mod sdf;

pub use layers::RoiLayers;
pub use sdf::SdfGrid;

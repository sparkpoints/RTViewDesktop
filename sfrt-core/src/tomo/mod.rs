//! SFRTtomo（Tomo-Disk）：TomoTherapy 1D-Slab，横断层大圆盘（§7）。Tomo-Ring 不迁移。
pub mod slab;

pub use slab::{TomoDiskParams, generate_slabs};

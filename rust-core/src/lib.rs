//! 与 UI、传输协议和异步运行时无关的 DICOM-RT 领域计算。
mod ct_index;
pub mod dicom_parser;
mod image_decode;
pub mod dvh_calculator;
pub mod dvh_stats;
pub mod export;
pub mod marching_squares;
pub mod mesh_generator;
pub mod session;
mod revision;
pub mod rtstruct_write;
pub mod slice;

#[cfg(test)]
mod parser_tests;

pub use ct_index::CtSeriesIndex;
pub use dicom_parser::{DicomData, DicomParser, DicomRoi, RoiContour, RtObjectInfo, RtSelection, LoadCounts};
pub use dvh_calculator::{compute_dvh, compute_dvh_with_backend, prepare_dvh_histograms, DvhBackend, DvhCalculator, DvhCoverage, DvhCurve, DvhHistogramInput, DvhSample};
pub use dvh_stats::{dose_at_volume, statistics, DvhStats};
pub use export::{export_csv, stats_to_csv};
pub use rtstruct_write::write_rtstruct;
pub use mesh_generator::{MeshGenerator, Wireframe};
pub use session::{StudySession, StudyStore, StoreCacheStats};
pub use slice::{
    compute_slice, DoseContour2D, Orientation, RoiContour2D, SliceRequest, SliceResult,
};

pub type Rgb = [u8; 3];

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RoiId {
    pub struct_uid: String,
    pub number: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CoreError {
    Cancelled,
    InvalidArgument(String),
    OutOfRange(String),
    NoDose,
    Load(String),
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "计算已取消"),
            Self::InvalidArgument(s) | Self::OutOfRange(s) | Self::Load(s) => f.write_str(s),
            Self::NoDose => write!(f, "Dose grid not loaded"),
        }
    }
}
impl std::error::Error for CoreError {}

pub(crate) fn check_cancel(cancel: &std::sync::atomic::AtomicBool) -> Result<(), CoreError> {
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        Err(CoreError::Cancelled)
    } else {
        Ok(())
    }
}

impl DicomData {
    pub fn roi_id(&self, roi: &DicomRoi) -> RoiId {
        RoiId {
            struct_uid: self.struct_uid.clone(),
            number: roi.number,
        }
    }
    pub fn roi(&self, id: &RoiId) -> Option<&DicomRoi> {
        if id.struct_uid != self.struct_uid {
            return None;
        }
        self.rois.iter().find(|r| r.number == id.number)
    }
}

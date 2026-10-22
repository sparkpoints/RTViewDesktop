use crate::{check_cancel, CoreError, DicomRoi};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wireframe {
    pub vertices: Vec<[f32; 3]>,
    pub edges: Vec<[u32; 2]>,
}

#[derive(Default)]
pub struct MeshGenerator;

impl MeshGenerator {
    pub fn new() -> Self {
        Self
    }

    /// 保留旧轮廓线框语义；quality 不改变采样，不声称执行表面重建。
    pub fn generate(&self, roi: &DicomRoi, quality: f32) -> Wireframe {
        self.generate_with_cancel(roi, quality, &AtomicBool::new(false))
            .expect("uncancelled")
    }

    pub fn generate_with_cancel(
        &self,
        roi: &DicomRoi,
        _quality: f32,
        cancel: &AtomicBool,
    ) -> Result<Wireframe, CoreError> {
        check_cancel(cancel)?;
        let mut mesh = Wireframe::default();
        for contour in &roi.contours {
            check_cancel(cancel)?;
            let start = mesh.vertices.len() as u32;
            let n = contour.points.len() / 3;
            for (i, p) in contour.points.chunks_exact(3).enumerate() {
                if i % 4096 == 0 {
                    check_cancel(cancel)?;
                }
                mesh.vertices.push([p[0], p[1], p[2]]);
                let index = start + i as u32;
                mesh.edges
                    .push([index, if i + 1 < n { index + 1 } else { start }]);
            }
        }
        check_cancel(cancel)?;
        Ok(mesh)
    }
}

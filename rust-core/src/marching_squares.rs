pub struct MarchingSquares {
    pub threshold: f32,
}

impl MarchingSquares {
    pub fn compute(&self, grid: &ndarray::Array2<f32>) -> Vec<Vec<f32>> {
        self.compute_with_cancel(grid, &std::sync::atomic::AtomicBool::new(false))
            .expect("uncancelled")
    }

    pub fn compute_with_cancel(
        &self,
        grid: &ndarray::Array2<f32>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<Vec<f32>>, crate::CoreError> {
        let (rows, cols) = grid.dim();
        let mut segments = Vec::new();

        crate::check_cancel(cancel)?;
        if rows < 2 || cols < 2 {
            return Ok(segments);
        }
        for r in 0..rows - 1 {
            crate::check_cancel(cancel)?;
            for c in 0..cols - 1 {
                let v0 = grid[[r, c]];
                let v1 = grid[[r, c + 1]];
                let v2 = grid[[r + 1, c + 1]];
                let v3 = grid[[r + 1, c]];

                let mut case = 0;
                if v0 >= self.threshold {
                    case |= 1;
                }
                if v1 >= self.threshold {
                    case |= 2;
                }
                if v2 >= self.threshold {
                    case |= 4;
                }
                if v3 >= self.threshold {
                    case |= 8;
                }

                match case {
                    1 | 14 => segments.push(self.interp(
                        (c, r),
                        (c + 1, r),
                        v0,
                        v1,
                        (c, r),
                        (c, r + 1),
                        v0,
                        v3,
                    )),
                    2 | 13 => segments.push(self.interp(
                        (c, r),
                        (c + 1, r),
                        v0,
                        v1,
                        (c + 1, r),
                        (c + 1, r + 1),
                        v1,
                        v2,
                    )),
                    3 | 12 => segments.push(self.interp(
                        (c, r),
                        (c, r + 1),
                        v0,
                        v3,
                        (c + 1, r),
                        (c + 1, r + 1),
                        v1,
                        v2,
                    )),
                    4 | 11 => segments.push(self.interp(
                        (c + 1, r),
                        (c + 1, r + 1),
                        v1,
                        v2,
                        (c, r + 1),
                        (c + 1, r + 1),
                        v3,
                        v2,
                    )),
                    5 => {
                        segments.push(self.interp(
                            (c, r),
                            (c + 1, r),
                            v0,
                            v1,
                            (c + 1, r),
                            (c + 1, r + 1),
                            v1,
                            v2,
                        ));
                        segments.push(self.interp(
                            (c, r),
                            (c, r + 1),
                            v0,
                            v3,
                            (c, r + 1),
                            (c + 1, r + 1),
                            v3,
                            v2,
                        ));
                    }
                    6 | 9 => segments.push(self.interp(
                        (c, r),
                        (c + 1, r),
                        v0,
                        v1,
                        (c, r + 1),
                        (c + 1, r + 1),
                        v3,
                        v2,
                    )),
                    7 | 8 => segments.push(self.interp(
                        (c, r),
                        (c, r + 1),
                        v0,
                        v3,
                        (c, r + 1),
                        (c + 1, r + 1),
                        v3,
                        v2,
                    )),
                    10 => {
                        segments.push(self.interp(
                            (c, r),
                            (c + 1, r),
                            v0,
                            v1,
                            (c, r),
                            (c, r + 1),
                            v0,
                            v3,
                        ));
                        segments.push(self.interp(
                            (c + 1, r),
                            (c + 1, r + 1),
                            v1,
                            v2,
                            (c, r + 1),
                            (c + 1, r + 1),
                            v3,
                            v2,
                        ));
                    }
                    _ => {}
                }
            }
        }
        Ok(segments)
    }

    fn interp(
        &self,
        p1: (usize, usize),
        p2: (usize, usize),
        v1: f32,
        v2: f32,
        p3: (usize, usize),
        p4: (usize, usize),
        v3: f32,
        v4: f32,
    ) -> Vec<f32> {
        let t1 = (self.threshold - v1) / (v2 - v1 + 1e-6);
        let x1 = p1.0 as f32 + (p2.0 as f32 - p1.0 as f32) * t1;
        let y1 = p1.1 as f32 + (p2.1 as f32 - p1.1 as f32) * t1;

        let t2 = (self.threshold - v3) / (v4 - v3 + 1e-6);
        let x2 = p3.0 as f32 + (p4.0 as f32 - p3.0 as f32) * t2;
        let y2 = p3.1 as f32 + (p4.1 as f32 - p3.1 as f32) * t2;

        vec![x1, y1, x2, y2]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::array;

    #[test]
    fn test_marching_squares_basic() {
        let grid = array![[0.0, 1.0], [0.0, 0.0]];
        let ms = MarchingSquares { threshold: 0.5 };
        let segments = ms.compute(&grid);
        assert_eq!(segments.len(), 1);
        let seg = &segments[0];
        // Case 2: v1 (top-right) is active
        // Interpolates between (0,0)-(1,0) and (1,0)-(1,1)
        // threshold 0.5 is exactly in middle
        assert!((seg[0] - 0.5).abs() < 0.01); // x1
        assert!((seg[1] - 0.0).abs() < 0.01); // y1
        assert!((seg[2] - 1.0).abs() < 0.01); // x2
        assert!((seg[3] - 0.5).abs() < 0.01); // y2
    }
}

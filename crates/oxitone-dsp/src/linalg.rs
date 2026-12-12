//! Minimal dense linear algebra for the graphic EQ solver (32×32 systems).

/// Row-major dense matrix.
#[derive(Debug, Clone, PartialEq)]
pub struct Matrix {
    rows: usize,
    cols: usize,
    data: Vec<f64>,
}

impl Matrix {
    pub fn zeros(rows: usize, cols: usize) -> Self {
        Matrix {
            rows,
            cols,
            data: vec![0.0; rows * cols],
        }
    }

    pub fn get(&self, r: usize, c: usize) -> f64 {
        self.data[r * self.cols + c]
    }

    pub fn set(&mut self, r: usize, c: usize, v: f64) {
        self.data[r * self.cols + c] = v;
    }

    fn row_mut(&mut self, r: usize) -> &mut [f64] {
        &mut self.data[r * self.cols..(r + 1) * self.cols]
    }

    /// `y = self · x`.
    pub fn mul_vec(&self, x: &[f64], y: &mut [f64]) {
        debug_assert_eq!(x.len(), self.cols);
        for (r, out) in y.iter_mut().enumerate().take(self.rows) {
            *out = self.data[r * self.cols..(r + 1) * self.cols]
                .iter()
                .zip(x)
                .map(|(a, b)| a * b)
                .sum();
        }
    }

    /// Regularised least-squares pseudo-inverse `(AᵀA + λI)⁻¹ Aᵀ`.
    pub fn ridge_pseudo_inverse(&self, lambda: f64) -> Matrix {
        let n = self.cols;
        // Augmented system [AᵀA + λI | Aᵀ], reduced with Gauss–Jordan.
        let mut aug = Matrix::zeros(n, n + self.rows);
        for i in 0..n {
            for j in 0..n {
                let dot: f64 = (0..self.rows)
                    .map(|k| self.get(k, i) * self.get(k, j))
                    .sum();
                aug.set(i, j, dot + if i == j { lambda } else { 0.0 });
            }
            for k in 0..self.rows {
                aug.set(i, n + k, self.get(k, i));
            }
        }
        for col in 0..n {
            let pivot = (col..n)
                .max_by(|&a, &b| aug.get(a, col).abs().total_cmp(&aug.get(b, col).abs()))
                .expect("non-empty range");
            if pivot != col {
                for c in 0..aug.cols {
                    aug.data.swap(pivot * aug.cols + c, col * aug.cols + c);
                }
            }
            let p = aug.get(col, col);
            aug.row_mut(col).iter_mut().for_each(|v| *v /= p);
            let pivot_row = aug.row_mut(col).to_vec();
            for r in (0..n).filter(|&r| r != col) {
                let factor = aug.get(r, col);
                if factor != 0.0 {
                    for (v, p) in aug.row_mut(r).iter_mut().zip(&pivot_row) {
                        *v -= factor * p;
                    }
                }
            }
        }
        let mut out = Matrix::zeros(n, self.rows);
        for i in 0..n {
            for k in 0..self.rows {
                out.set(i, k, aug.get(i, n + k));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pseudo_inverse_solves_square_system() {
        let mut a = Matrix::zeros(3, 3);
        for (i, v) in [4.0, 1.0, 0.0, 1.0, 3.0, 1.0, 0.0, 1.0, 2.0]
            .iter()
            .enumerate()
        {
            a.set(i / 3, i % 3, *v);
        }
        let p = a.ridge_pseudo_inverse(0.0);
        let x = [1.0, -2.0, 3.0];
        let mut b = [0.0; 3];
        a.mul_vec(&x, &mut b);
        let mut solved = [0.0; 3];
        p.mul_vec(&b, &mut solved);
        for (s, e) in solved.iter().zip(&x) {
            assert!((s - e).abs() < 1e-12);
        }
    }
}

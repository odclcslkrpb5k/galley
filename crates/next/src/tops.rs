//! Where each leaf starts. Estimates at first, exact as leaves are laid out.

/// The leaves' starts, from the first one's, and where the last ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tops(Vec<i64>);

impl Tops {
    pub(crate) fn new(heights: impl Iterator<Item = i64>) -> Self {
        let mut end = 0;
        let ends = heights.map(|height| {
            end += height;
            end
        });
        Self(std::iter::once(0).chain(ends).collect())
    }

    /// The height of all leaves.
    pub(crate) fn end(&self) -> i64 {
        self.0.last().copied().unwrap_or(0)
    }

    pub(crate) fn start(&self, leaf: usize) -> Option<i64> {
        self.0.get(leaf).copied()
    }

    /// The leaf at a height, or the nearest.
    pub(crate) fn leaf_at(&self, y: i64) -> usize {
        self.0
            .partition_point(|&top| top <= y)
            .saturating_sub(1)
            .min(self.leaves().saturating_sub(1))
    }

    /// The leaves with any part from `top` up to `bottom`.
    pub(crate) fn between(&self, top: i64, bottom: i64) -> std::ops::Range<usize> {
        let after = self.0.partition_point(|&start| start < bottom);
        self.leaf_at(top)..after.min(self.leaves())
    }

    fn leaves(&self) -> usize {
        self.0.len().saturating_sub(1)
    }

    /// Gives leaves their exact heights: `heights` in the order of the leaves.
    pub(crate) fn set(&mut self, heights: &[(usize, i64)]) {
        let mut exact = heights.iter().peekable();
        let (mut before, mut shift) = (0, 0);
        for (leaf, top) in self.0.iter_mut().enumerate() {
            let old = *top;
            // The leaf that ends here is the one before.
            if let Some(&(_, height)) = exact.next_if(|(of, _)| of + 1 == leaf) {
                shift += height - (old - before);
            }
            *top = old + shift;
            before = old;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tops() -> Tops {
        Tops::new([10, 20, 30, 40].into_iter())
    }

    #[test]
    fn exact_heights_move_what_is_below() {
        let mut tops = tops();
        tops.set(&[(1, 25), (3, 5)]);
        assert_eq!(tops, Tops::new([10, 25, 30, 5].into_iter()));
        tops.set(&[(0, 0), (1, 1), (2, 2), (3, 3)]);
        assert_eq!(tops, Tops::new([0, 1, 2, 3].into_iter()));
        tops.set(&[]);
        assert_eq!(tops.end(), 6);
    }

    #[test]
    fn a_height_is_in_one_leaf() {
        let tops = tops();
        let at: Vec<_> = [-5, 0, 9, 10, 29, 30, 99, 100, 5000]
            .iter()
            .map(|&y| tops.leaf_at(y))
            .collect();
        assert_eq!(at, [0, 0, 0, 1, 1, 2, 3, 3, 3]);
    }

    #[test]
    fn leaves_in_sight_are_those_with_a_part_in_it() {
        let tops = tops();
        assert_eq!(tops.between(0, 10), 0..1);
        assert_eq!(tops.between(9, 11), 0..2);
        assert_eq!(tops.between(10, 61), 1..4);
        assert_eq!(tops.between(-50, 5000), 0..4);
    }

    #[test]
    fn an_empty_document_has_no_leaves() {
        let tops = Tops::new(std::iter::empty());
        assert_eq!((tops.end(), tops.between(0, 500)), (0, 0..0));
    }
}

//! Fits the sections of the settings window into its one height, by opening and closing them.

/// Of a section's title.
pub const HEAD: f32 = 38.0;
/// Below the last section.
const BELOW: f32 = 14.0;

/// What's inside a section.
#[derive(Clone, Copy)]
pub struct Rows {
    pub count: usize,
    /// How high a row is, at least and at most.
    pub height: (f32, f32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub open: bool,
    /// Top of its title.
    pub y: f32,
    pub row: f32,
    /// Of what's under the title.
    pub height: f32,
}

/// Which sections are open, in the order they were opened.
pub struct Fold(pub Vec<usize>);

impl Fold {
    pub fn is_open(&self, i: usize) -> bool {
        self.0.contains(&i)
    }

    /// Opens or closes a section, and closes others if there isn't room.
    pub fn flip<const N: usize>(&mut self, i: usize, rows: &[Rows; N], space: f32) {
        if self.is_open(i) {
            self.0.retain(|&o| o != i);
        } else {
            self.0.push(i);
            self.make_room(rows, space, Some(i));
        }
    }

    /// Closes what was opened longest ago, but never `keep`. Without one, closes what was opened last.
    pub fn make_room<const N: usize>(&mut self, rows: &[Rows; N], space: f32, keep: Option<usize>) {
        while self.0.len() > 1 && self.least(rows) > space - N as f32 * HEAD - BELOW {
            let first = |k| self.0.iter().position(|&o| o != k);
            self.0.remove(keep.and_then(first).unwrap_or(self.0.len() - 1));
        }
    }

    fn least<const N: usize>(&self, rows: &[Rows; N]) -> f32 {
        self.0.iter().map(|&i| rows[i].count as f32 * rows[i].height.0).sum()
    }

    /// Where everything goes, from `top` down. The last section stays at the bottom.
    pub fn places<const N: usize>(&self, rows: &[Rows; N], top: f32, space: f32) -> [Place; N] {
        let stretches = |r: &Rows| r.height.1 > r.height.0;
        let open = |i: &usize| self.is_open(*i);
        let fixed: f32 =
            (0..N).filter(open).map(|i| &rows[i]).filter(|r| !stretches(r)).map(|r| r.count as f32 * r.height.0).sum();
        let sharing: usize = (0..N).filter(open).map(|i| &rows[i]).filter(|r| stretches(r)).map(|r| r.count).sum();
        let share = ((space - N as f32 * HEAD - BELOW - fixed) / sharing.max(1) as f32).floor();

        let mut y = top;
        std::array::from_fn(|i| {
            let r = &rows[i];
            let row = if stretches(r) { share.clamp(r.height.0, r.height.1) } else { r.height.0 };
            let height = if self.is_open(i) { r.count as f32 * row } else { 0.0 };
            if i == N - 1 {
                y = y.max(top + space - BELOW - HEAD - height);
            }
            let place = Place { open: self.is_open(i), y, row, height };
            y += HEAD + height;
            place
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: f32 = 84.0;
    const SPACE: f32 = 548.0 - TOP;
    const GAME: [Rows; 3] = [
        Rows { count: 4, height: (34.0, 50.0) },
        Rows { count: 1, height: (44.0, 44.0) },
        Rows { count: 4, height: (38.0, 38.0) },
    ];
    const MUSIC: [Rows; 3] = [Rows { count: 6, ..GAME[0] }, GAME[1], Rows { count: 3, ..GAME[2] }];

    fn never_outside(fold: &Fold, rows: &[Rows; 3], space: f32) {
        let places = fold.places(rows, TOP, space);
        for pair in places.windows(2) {
            assert!(pair[0].y + HEAD + pair[0].height <= pair[1].y, "{places:?}");
        }
        assert_eq!(places[2].y + HEAD + places[2].height, TOP + space - BELOW, "{places:?}");
    }

    #[test]
    fn whatever_is_opened_there_is_room_for_it() {
        for rows in [&GAME, &MUSIC] {
            // Alone, above a button, and above a button with two lines about what went wrong.
            for space in [SPACE, SPACE - 94.0, SPACE - 112.0] {
                let mut fold = Fold(vec![0, 1]);
                fold.make_room(rows, space, None);
                never_outside(&fold, rows, space);
                for i in [2, 0, 1, 2, 2, 1, 0, 0, 2] {
                    let was_open = fold.is_open(i);
                    fold.flip(i, rows, space);
                    assert_ne!(fold.is_open(i), was_open);
                    never_outside(&fold, rows, space);
                }
            }
        }
    }

    #[test]
    fn the_one_opened_longest_ago_makes_room() {
        let mut fold = Fold(vec![0, 1]);
        fold.flip(2, &GAME, SPACE);
        assert_eq!(fold.0, [0, 1, 2], "all of game mode fits");
        fold.make_room(&MUSIC, SPACE, None);
        assert_eq!(fold.0, [0, 1], "changing the mode closes what was opened last");
        fold.flip(2, &MUSIC, SPACE);
        assert_eq!(fold.0, [1, 2]);
    }
}

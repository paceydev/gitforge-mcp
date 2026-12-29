//! Where each job is drawn: in columns from left to right, every job to the
//! right of what it waits for.
//!
//! The places depend only on the jobs and their dependencies, never on
//! their states, so a refresh moves nothing unless the jobs themselves
//! change.

use serde::Serialize;

pub const NODE_WIDTH: f64 = 216.0;
pub const NODE_HEIGHT: f64 = 60.0;
const COLUMN_GAP: f64 = 84.0;
const ROW_GAP: f64 = 20.0;
/// The room an edge takes where it passes a column.
const LANE_HEIGHT: f64 = 6.0;
const HALF_NODE: f64 = NODE_HEIGHT / 2.0;
const HALF_GAP: f64 = ROW_GAP / 2.0;
const HALF_LANE: f64 = LANE_HEIGHT / 2.0;
const ORDER_SWEEPS: usize = 16;
const PLACE_SWEEPS: usize = 12;
const BITS: usize = u64::BITS as usize;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    /// Other edges already say it: the job is also reached through another
    /// it waits for.
    pub implied: bool,
    /// The way it is drawn, clear of the jobs it passes.
    pub points: Vec<Point>,
}

#[derive(Debug, Clone, Default)]
pub struct Layout {
    /// Each job's top left corner.
    pub places: Vec<Point>,
    pub edges: Vec<Edge>,
    pub width: f64,
    pub height: f64,
}

/// Lays out `count` jobs. An edge that would close a circle is dropped: no
/// forge runs such a workflow, but a file can say it.
pub fn layout(count: usize, edges: &[(usize, usize)]) -> Layout {
    if count > 0 {
        laid_out(count, edges)
    } else {
        Layout::default()
    }
}

fn laid_out(count: usize, edges: &[(usize, usize)]) -> Layout {
    let edges = without_circles(count, edges);
    let order = topological(count, &edges);
    let columns = columns(count, &edges, &order);
    let implied = implied(count, &edges, &order);
    let mut grid = Grid::new(&columns, &edges, &implied);
    grid.untangle();
    grid.place();
    grid.draw(&columns, &edges, &implied)
}

fn successors(count: usize, edges: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut next = vec![Vec::new(); count];
    for (from, to) in edges {
        next[*from].push(*to);
    }
    next
}

fn without_circles(count: usize, edges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut kept: Vec<(usize, usize)> = Vec::with_capacity(edges.len());
    let mut known = edges.to_vec();
    known.sort_unstable();
    known.dedup();
    known.retain(|(from, to)| from != to && *from < count && *to < count);
    if topological(count, &known).len() == count {
        return known;
    }
    for edge in known {
        kept.push(edge);
        if topological(count, &kept).len() < count {
            kept.pop();
        }
    }
    kept
}

/// The jobs, each after what it waits for; those in a circle are left out.
fn topological(count: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    let next = successors(count, edges);
    let mut waiting = vec![0usize; count];
    for (_, to) in edges {
        waiting[*to] += 1;
    }
    let mut order: Vec<usize> = (0..count).filter(|n| waiting[*n] == 0).collect();
    let mut at = 0;
    while at < order.len() {
        for to in &next[order[at]] {
            waiting[*to] -= 1;
            if waiting[*to] == 0 {
                order.push(*to);
            }
        }
        at += 1;
    }
    order
}

/// Each job's column: one past the furthest of those it waits for.
fn columns(count: usize, edges: &[(usize, usize)], order: &[usize]) -> Vec<usize> {
    let next = successors(count, edges);
    let mut column = vec![0; count];
    for from in order {
        for to in &next[*from] {
            column[*to] = column[*to].max(column[*from] + 1);
        }
    }
    column
}

/// Which edges other edges already imply.
fn implied(count: usize, edges: &[(usize, usize)], order: &[usize]) -> Vec<bool> {
    let next = successors(count, edges);
    let words = count.div_ceil(BITS);
    let mut reach = vec![vec![0u64; words]; count];
    let has = |set: &[u64], n: usize| set[n / BITS] >> (n % BITS) & 1 == 1;
    for from in order.iter().rev() {
        let mut set = vec![0u64; words];
        for to in &next[*from] {
            set[to / BITS] |= 1 << (to % BITS);
            for (mine, theirs) in set.iter_mut().zip(&reach[*to]) {
                *mine |= theirs;
            }
        }
        reach[*from] = set;
    }
    edges
        .iter()
        .map(|(from, to)| {
            next[*from]
                .iter()
                .any(|via| via != to && has(&reach[*via], *to))
        })
        .collect()
}

/// The jobs, and a lane through each column that a longer edge passes.
struct Grid {
    jobs: usize,
    /// What is in each column, from the top.
    rows: Vec<Vec<usize>>,
    /// The neighbours of each cell in the column before and after.
    before: Vec<Vec<usize>>,
    after: Vec<Vec<usize>>,
    /// The lanes of each edge, in column order.
    lanes: Vec<Vec<usize>>,
    /// Each cell's middle.
    middle: Vec<f64>,
}

impl Grid {
    fn new(columns: &[usize], edges: &[(usize, usize)], implied: &[bool]) -> Self {
        let depth = columns.iter().max().map_or(0, |c| c + 1);
        let mut grid = Grid {
            jobs: columns.len(),
            rows: vec![Vec::new(); depth],
            before: vec![Vec::new(); columns.len()],
            after: vec![Vec::new(); columns.len()],
            lanes: vec![Vec::new(); edges.len()],
            middle: Vec::new(),
        };
        for (job, column) in columns.iter().enumerate() {
            grid.rows[*column].push(job);
        }
        for (n, (from, to)) in edges.iter().enumerate() {
            if implied[n] {
                continue;
            }
            let mut last = *from;
            for column in columns[*from] + 1..columns[*to] {
                let lane = grid.before.len();
                grid.before.push(Vec::new());
                grid.after.push(Vec::new());
                grid.rows[column].push(lane);
                grid.lanes[n].push(lane);
                grid.link(last, lane);
                last = lane;
            }
            grid.link(last, *to);
        }
        grid
    }

    fn link(&mut self, from: usize, to: usize) {
        self.after[from].push(to);
        self.before[to].push(from);
    }

    /// Orders each column so that few edges cross.
    fn untangle(&mut self) {
        let mut best = (self.crossings(), self.rows.clone());
        for sweep in 0..ORDER_SWEEPS {
            let forward = sweep % 2 == 0;
            for step in 1..self.rows.len() {
                let column = if forward {
                    step
                } else {
                    self.rows.len() - 1 - step
                };
                self.sort_column(column, forward);
            }
            let crossings = self.crossings();
            if crossings < best.0 {
                best = (crossings, self.rows.clone());
            }
        }
        self.rows = best.1;
    }

    /// Puts each cell of a column beside its neighbours' average row.
    fn sort_column(&mut self, column: usize, forward: bool) {
        let beside = if forward { column - 1 } else { column + 1 };
        let mut row = vec![0.0; self.before.len()];
        for (n, cell) in self.rows[beside].iter().enumerate() {
            row[*cell] = n as f64;
        }
        let links = if forward { &self.before } else { &self.after };
        let mut keyed: Vec<(f64, usize)> = self.rows[column]
            .iter()
            .enumerate()
            .map(|(n, cell)| (average(&links[*cell], &row).unwrap_or(n as f64), *cell))
            .collect();
        keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.rows[column] = keyed.into_iter().map(|(_, cell)| cell).collect();
    }

    fn crossings(&self) -> usize {
        let mut row = vec![0; self.before.len()];
        for cells in &self.rows {
            for (n, cell) in cells.iter().enumerate() {
                row[*cell] = n;
            }
        }
        self.rows
            .iter()
            .map(|cells| {
                let ends: Vec<usize> = cells
                    .iter()
                    .flat_map(|cell| {
                        let mut to: Vec<usize> =
                            self.after[*cell].iter().map(|c| row[*c]).collect();
                        to.sort_unstable();
                        to
                    })
                    .collect();
                inversions(&ends)
            })
            .sum()
    }

    fn half_height(&self, cell: usize) -> f64 {
        if cell < self.jobs {
            HALF_NODE
        } else {
            HALF_LANE
        }
    }

    /// Gives every cell a height on the page: near its neighbours, in its
    /// column's order, and clear of the cells beside it.
    fn place(&mut self) {
        self.middle = vec![0.0; self.before.len()];
        for column in 0..self.rows.len() {
            let wanted = vec![0.0; self.rows[column].len()];
            self.settle(column, &wanted);
        }
        for sweep in 0..PLACE_SWEEPS {
            let forward = sweep % 2 == 0;
            for step in 0..self.rows.len() {
                let column = if forward {
                    step
                } else {
                    self.rows.len() - 1 - step
                };
                let wanted: Vec<f64> = self.rows[column]
                    .iter()
                    .map(|cell| self.wanted(*cell, forward))
                    .collect();
                self.settle(column, &wanted);
            }
        }
        let top = (0..self.middle.len())
            .map(|cell| self.middle[cell] - self.half_height(cell))
            .fold(f64::INFINITY, f64::min);
        self.middle.iter_mut().for_each(|y| *y -= top);
    }

    fn wanted(&self, cell: usize, forward: bool) -> f64 {
        let (first, second) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        average(&first[cell], &self.middle)
            .or_else(|| average(&second[cell], &self.middle))
            .unwrap_or(self.middle[cell])
    }

    /// Puts a column's cells as near to `wanted` as their order and the
    /// gaps between them allow: neighbours that would overlap move together
    /// to their average.
    fn settle(&mut self, column: usize, wanted: &[f64]) {
        let cells = &self.rows[column];
        let mut offsets = Vec::with_capacity(cells.len());
        let mut offset = 0.0;
        for (n, cell) in cells.iter().enumerate() {
            if n > 0 {
                let above = cells[n - 1];
                offset += self.half_height(above) + self.half_height(*cell) + ROW_GAP;
            }
            offsets.push(offset);
        }
        // Each block: the sum of what its cells want, and how many.
        let mut blocks: Vec<(f64, usize)> = Vec::new();
        for (want, offset) in wanted.iter().zip(&offsets) {
            let mut block = (want - offset, 1);
            while let Some(last) = blocks.last()
                && last.0 / last.1 as f64 > block.0 / block.1 as f64
            {
                block = (block.0 + last.0, block.1 + last.1);
                blocks.pop();
            }
            blocks.push(block);
        }
        let starts = blocks
            .iter()
            .flat_map(|(sum, size)| std::iter::repeat_n(sum / *size as f64, *size));
        for ((cell, offset), start) in cells.iter().zip(&offsets).zip(starts) {
            self.middle[*cell] = start + offset;
        }
    }

    fn draw(&self, columns: &[usize], edges: &[(usize, usize)], implied: &[bool]) -> Layout {
        let left = |column: usize| column as f64 * (NODE_WIDTH + COLUMN_GAP);
        let places: Vec<Point> = columns
            .iter()
            .enumerate()
            .map(|(job, column)| Point {
                x: left(*column),
                y: self.middle[job] - HALF_NODE,
            })
            .collect();
        let edges = edges
            .iter()
            .enumerate()
            .map(|(n, (from, to))| {
                let start = self.middle[*from];
                let end = self.middle[*to];
                let mut points = vec![Point {
                    x: left(columns[*from]) + NODE_WIDTH,
                    y: start,
                }];
                let mut y = start;
                for column in columns[*from] + 1..columns[*to] {
                    y = match self.lanes[n].get(column - columns[*from] - 1) {
                        Some(lane) => self.middle[*lane],
                        None => self.gap_near(column, y.midpoint(end)),
                    };
                    let x = left(column);
                    points.push(Point { x, y });
                    points.push(Point {
                        x: x + NODE_WIDTH,
                        y,
                    });
                }
                points.push(Point {
                    x: left(columns[*to]),
                    y: end,
                });
                Edge {
                    from: *from,
                    to: *to,
                    implied: implied[n],
                    points,
                }
            })
            .collect();
        let bottom = (0..self.middle.len())
            .map(|cell| self.middle[cell] + self.half_height(cell))
            .fold(f64::NEG_INFINITY, f64::max);
        Layout {
            places,
            edges,
            width: left(self.rows.len() - 1) + NODE_WIDTH,
            height: bottom,
        }
    }

    /// The height nearest `y` that is between the jobs of a column.
    fn gap_near(&self, column: usize, y: f64) -> f64 {
        let clear = HALF_NODE + HALF_GAP;
        let jobs = || {
            self.rows[column]
                .iter()
                .filter(|cell| **cell < self.jobs)
                .map(|cell| self.middle[*cell])
        };
        if jobs().all(|m| (m - y).abs() >= clear) {
            return y;
        }
        jobs()
            .flat_map(|m| [m - clear, m + clear])
            .filter(|gap| jobs().all(|m| (m - gap).abs() >= clear))
            .min_by(|a, b| (a - y).abs().total_cmp(&(b - y).abs()))
            .unwrap_or(y)
    }
}

fn average(cells: &[usize], at: &[f64]) -> Option<f64> {
    (!cells.is_empty()).then(|| cells.iter().map(|c| at[*c]).sum::<f64>() / cells.len() as f64)
}

/// How many pairs are out of order.
fn inversions(values: &[usize]) -> usize {
    let size = values.iter().max().map_or(0, |m| m + 1);
    let mut seen = vec![0usize; size + 1];
    let mut found = 0;
    for (n, value) in values.iter().enumerate() {
        let mut not_above = 0;
        let mut at = value + 1;
        while at > 0 {
            not_above += seen[at];
            at &= at - 1;
        }
        found += n - not_above;
        let mut at = value + 1;
        while at <= size {
            seen[at] += 1;
            at += at.isolate_lowest_one();
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing overlaps, every edge goes right, and no edge crosses a job.
    fn assert_clean(found: &Layout) {
        for (n, a) in found.places.iter().enumerate() {
            for b in &found.places[n + 1..] {
                assert!(
                    a.x != b.x || (a.y - b.y).abs() >= NODE_HEIGHT,
                    "{a:?} {b:?}"
                );
            }
        }
        for edge in &found.edges {
            assert!(found.places[edge.from].x < found.places[edge.to].x);
            for pass in edge.points[1..edge.points.len() - 1].chunks(2) {
                let hit = found
                    .places
                    .iter()
                    .any(|p| p.x == pass[0].x && pass[0].y > p.y && pass[0].y < p.y + NODE_HEIGHT);
                assert!(!hit, "{edge:?} crosses a job");
            }
        }
    }

    #[test]
    fn a_fork_and_join_has_three_columns_and_is_centred() {
        let found = layout(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        assert_clean(&found);
        let x: Vec<f64> = found.places.iter().map(|p| p.x).collect();
        assert!(x[0] < x[1] && x[1] == x[2] && x[2] < x[3]);
        assert_eq!(found.places[0].y, found.places[3].y);
        assert!(found.edges.iter().all(|e| !e.implied));
    }

    #[test]
    fn an_edge_said_by_others_is_implied_and_still_drawn() {
        let found = layout(3, &[(0, 1), (1, 2), (0, 2)]);
        assert_clean(&found);
        let implied: Vec<(usize, usize)> = found
            .edges
            .iter()
            .filter(|e| e.implied)
            .map(|e| (e.from, e.to))
            .collect();
        assert_eq!(implied, [(0, 2)]);
        assert_eq!(found.edges.len(), 3);
    }

    #[test]
    fn a_circle_loses_an_edge_rather_than_hanging() {
        let found = layout(3, &[(0, 1), (1, 2), (2, 0), (1, 1), (0, 9)]);
        assert_clean(&found);
        assert_eq!(found.edges.len(), 2);
    }

    #[test]
    fn a_wide_dense_graph_stays_clean_and_repeats_exactly() {
        // Five columns of twelve, each job waiting for a spread of earlier
        // ones, near and far.
        let mut edges = Vec::new();
        for to in 12..60 {
            for step in [7, 12, 17, 29] {
                if to >= step {
                    edges.push((to - step, to));
                }
            }
        }
        let found = layout(60, &edges);
        assert_clean(&found);
        assert_eq!(found.edges.len(), edges.len());
        let again = layout(60, &edges);
        assert_eq!((found.places, found.edges), (again.places, again.edges));
    }

    #[test]
    fn no_jobs_and_no_edges() {
        assert!(layout(0, &[]).places.is_empty());
        assert_clean(&layout(5, &[]));
    }

    #[test]
    fn inversions_count_crossings() {
        assert_eq!(inversions(&[0, 1, 2]), 0);
        assert_eq!(inversions(&[2, 1, 0]), 3);
        assert_eq!(inversions(&[1, 1, 0]), 2);
    }
}

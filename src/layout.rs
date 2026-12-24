//! Pane layout: a binary split tree with pure geometry, no windowing code.
//!
//! Leaves are panes and inner nodes are splits with a direction and a ratio.
//! All coordinates are `f32` physical pixels. Every operation tolerates
//! hostile input (NaN, infinities, negative or zero-sized areas) by clamping
//! instead of panicking.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub type PaneId = u64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Half-open containment: `x..x+w` and `y..y+h`.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let (rx, ry) = (f64::from(self.x), f64::from(self.y));
        x >= rx && x < rx + f64::from(self.w) && y >= ry && y < ry + f64::from(self.h)
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    fn sanitized(self) -> Rect {
        let coord = |v: f32| {
            if v.is_finite() {
                v.clamp(-MAX_COORD, MAX_COORD)
            } else {
                0.0
            }
        };
        let extent = |v: f32| {
            if v.is_finite() {
                v.clamp(0.0, MAX_COORD)
            } else {
                0.0
            }
        };
        Rect::new(coord(self.x), coord(self.y), extent(self.w), extent(self.h))
    }

    fn expanded(self, by: f32) -> Rect {
        Rect::new(
            self.x - by,
            self.y - by,
            self.w + 2.0 * by,
            self.h + 2.0 * by,
        )
    }
}

/// Vertical = two panes SIDE BY SIDE separated by a vertical divider (new pane on the right).
/// Horizontal = two panes STACKED separated by a horizontal divider (new pane below).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDir {
    Vertical,
    Horizontal,
}

impl SplitDir {
    fn flipped(self) -> Self {
        match self {
            SplitDir::Vertical => SplitDir::Horizontal,
            SplitDir::Horizontal => SplitDir::Vertical,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Index of the split node in depth-first (a-before-b, parent-before-children)
/// order; stable while the tree shape is unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DividerId(pub usize);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Divider {
    pub id: DividerId,
    pub dir: SplitDir,
    pub rect: Rect,
}

/// Gutter thickness.
pub const DIVIDER_PX: f32 = 2.0;
/// Minimum extent of any pane along a split axis (when space allows).
pub const MIN_PANE_PX: f32 = 80.0;
pub const DEFAULT_RATIO: f32 = 0.5;

const RATIO_MIN: f32 = 0.05;
const RATIO_MAX: f32 = 0.95;
const HALF_GUTTER: f32 = DIVIDER_PX / 2.0;
/// Below this extent the minimum pane size cannot be honoured and splits stay centred.
const MIN_SPLIT_EXTENT: f32 = 2.0 * MIN_PANE_PX + DIVIDER_PX;
const MAX_COORD: f32 = 1.0e9;
const MAX_SAVED_DEPTH: usize = 128;
/// Pixel slack for deciding that two rounded extents are "the same".
const TIE_PX: f32 = 1.0;
const EPS: f32 = 1.0e-3;

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Leaf(PaneId),
    Split {
        dir: SplitDir,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

impl Node {
    fn collect_leaves(&self, out: &mut Vec<PaneId>) {
        match self {
            Node::Leaf(id) => out.push(*id),
            Node::Split { a, b, .. } => {
                a.collect_leaves(out);
                b.collect_leaves(out);
            }
        }
    }

    fn collect_splits(&self, out: &mut Vec<(SplitDir, f32)>) {
        if let Node::Split { dir, ratio, a, b } = self {
            out.push((*dir, *ratio));
            a.collect_splits(out);
            b.collect_splits(out);
        }
    }

    fn count(&self) -> usize {
        match self {
            Node::Leaf(_) => 1,
            Node::Split { a, b, .. } => a.count() + b.count(),
        }
    }

    fn contains(&self, id: PaneId) -> bool {
        match self {
            Node::Leaf(p) => *p == id,
            Node::Split { a, b, .. } => a.contains(id) || b.contains(id),
        }
    }

    /// The `n`th split node in depth-first order; `n` is consumed as the walk advances.
    fn nth_split_mut(&mut self, n: &mut usize) -> Option<&mut Node> {
        if let Node::Split { .. } = self {
            if *n == 0 {
                return Some(self);
            }
            *n -= 1;
        }
        match self {
            Node::Leaf(_) => None,
            Node::Split { a, b, .. } => a.nth_split_mut(n).or_else(|| b.nth_split_mut(n)),
        }
    }

    /// Splits that contain `id`, outermost first, as (split index, `id` is in the first child).
    fn path_to(&self, id: PaneId) -> Option<Vec<(usize, bool)>> {
        fn go(node: &Node, id: PaneId, next: &mut usize, path: &mut Vec<(usize, bool)>) -> bool {
            match node {
                Node::Leaf(p) => *p == id,
                Node::Split { a, b, .. } => {
                    let me = *next;
                    *next += 1;
                    path.push((me, true));
                    if go(a, id, next, path) {
                        return true;
                    }
                    path.pop();
                    path.push((me, false));
                    if go(b, id, next, path) {
                        return true;
                    }
                    path.pop();
                    false
                }
            }
        }
        let mut path = Vec::new();
        go(self, id, &mut 0, &mut path).then_some(path)
    }

    /// Splits count along `axis` when nested directly in the same direction.
    fn weight(&self, axis: SplitDir) -> f32 {
        match self {
            Node::Split { dir, a, b, .. } if *dir == axis => a.weight(axis) + b.weight(axis),
            _ => 1.0,
        }
    }

    fn equalize(&mut self) {
        if let Node::Split { dir, ratio, a, b } = self {
            let (wa, wb) = (a.weight(*dir), b.weight(*dir));
            *ratio = (wa / (wa + wb)).clamp(RATIO_MIN, RATIO_MAX);
            a.equalize();
            b.equalize();
        }
    }

    fn split_leaf(&mut self, target: PaneId, dir: SplitDir, new_id: PaneId) -> bool {
        match self {
            Node::Leaf(id) if *id == target => {
                *self = Node::Split {
                    dir,
                    ratio: DEFAULT_RATIO,
                    a: Box::new(Node::Leaf(target)),
                    b: Box::new(Node::Leaf(new_id)),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => {
                a.split_leaf(target, dir, new_id) || b.split_leaf(target, dir, new_id)
            }
        }
    }

    fn remove_leaf(&mut self, id: PaneId) -> bool {
        let Node::Split { a, b, .. } = self else {
            return false;
        };
        let sibling = if matches!(**a, Node::Leaf(p) if p == id) {
            Some(std::mem::replace(&mut **b, Node::Leaf(id)))
        } else if matches!(**b, Node::Leaf(p) if p == id) {
            Some(std::mem::replace(&mut **a, Node::Leaf(id)))
        } else {
            None
        };
        match sibling {
            Some(sibling) => {
                *self = sibling;
                true
            }
            None => a.remove_leaf(id) || b.remove_leaf(id),
        }
    }

    fn swap_leaves(&mut self, x: PaneId, y: PaneId) {
        match self {
            Node::Leaf(id) if *id == x => *id = y,
            Node::Leaf(id) if *id == y => *id = x,
            Node::Leaf(_) => {}
            Node::Split { a, b, .. } => {
                a.swap_leaves(x, y);
                b.swap_leaves(x, y);
            }
        }
    }

    fn to_saved(&self, order: &[PaneId]) -> SavedNode {
        match self {
            Node::Leaf(id) => SavedNode::Leaf {
                pane: order.iter().position(|p| p == id).unwrap_or(0),
            },
            Node::Split { dir, ratio, a, b } => SavedNode::Split {
                dir: *dir,
                ratio: *ratio,
                a: Box::new(a.to_saved(order)),
                b: Box::new(b.to_saved(order)),
            },
        }
    }

    fn from_saved(
        saved: &SavedNode,
        ids: &[PaneId],
        seen: &mut HashSet<PaneId>,
        depth: usize,
    ) -> Option<Node> {
        if depth > MAX_SAVED_DEPTH {
            return None;
        }
        match saved {
            SavedNode::Leaf { pane } => {
                let id = *ids.get(*pane)?;
                seen.insert(id).then_some(Node::Leaf(id))
            }
            SavedNode::Split { dir, ratio, a, b } => Some(Node::Split {
                dir: *dir,
                ratio: sanitize_ratio(*ratio),
                a: Box::new(Node::from_saved(a, ids, seen, depth + 1)?),
                b: Box::new(Node::from_saved(b, ids, seen, depth + 1)?),
            }),
        }
    }
}

fn sanitize_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(RATIO_MIN, RATIO_MAX)
    } else {
        DEFAULT_RATIO
    }
}

fn pos_bounds(extent: f32) -> (f32, f32) {
    (
        MIN_PANE_PX + HALF_GUTTER,
        (extent - MIN_PANE_PX - HALF_GUTTER).floor(),
    )
}

/// Gutter centre offset from the start of a node's extent.
fn split_pos(extent: f32, ratio: f32) -> f32 {
    if extent < MIN_SPLIT_EXTENT {
        return (extent * 0.5).floor();
    }
    let (lo, hi) = pos_bounds(extent);
    (extent * sanitize_ratio(ratio)).floor().clamp(lo, hi)
}

/// Ratio that places the gutter centre at `pos` px, clamped to keep `MIN_PANE_PX` on both sides.
fn ratio_for_pos(extent: f32, pos: f32) -> f32 {
    if extent < MIN_SPLIT_EXTENT {
        return DEFAULT_RATIO;
    }
    let (lo, hi) = pos_bounds(extent);
    // The half-pixel keeps `floor(extent * ratio)` on `pos` despite f32 rounding.
    (pos.floor().clamp(lo, hi) + 0.5) / extent
}

/// (first extent, gutter thickness, second extent) of a node's extent.
fn split_extent(extent: f32, ratio: f32) -> (f32, f32, f32) {
    let gutter = DIVIDER_PX.min(extent);
    let pos = split_pos(extent, ratio);
    let first = (pos - gutter / 2.0).clamp(0.0, extent - gutter);
    (first, gutter, extent - gutter - first)
}

fn divide(area: Rect, dir: SplitDir, ratio: f32) -> (Rect, Rect, Rect) {
    match dir {
        SplitDir::Vertical => {
            let (a, g, b) = split_extent(area.w, ratio);
            (
                Rect::new(area.x, area.y, a, area.h),
                Rect::new(area.x + a, area.y, g, area.h),
                Rect::new(area.x + a + g, area.y, b, area.h),
            )
        }
        SplitDir::Horizontal => {
            let (a, g, b) = split_extent(area.h, ratio);
            (
                Rect::new(area.x, area.y, area.w, a),
                Rect::new(area.x, area.y + a, area.w, g),
                Rect::new(area.x, area.y + a + g, area.w, b),
            )
        }
    }
}

struct SplitInfo {
    dir: SplitDir,
    area: Rect,
    gutter: Rect,
}

impl SplitInfo {
    fn extent(&self) -> f32 {
        match self.dir {
            SplitDir::Vertical => self.area.w,
            SplitDir::Horizontal => self.area.h,
        }
    }

    /// Gutter centre offset from the start of the split's area.
    fn pos(&self) -> f32 {
        match self.dir {
            SplitDir::Vertical => self.gutter.x - self.area.x + self.gutter.w / 2.0,
            SplitDir::Horizontal => self.gutter.y - self.area.y + self.gutter.h / 2.0,
        }
    }

    fn origin(&self) -> f32 {
        match self.dir {
            SplitDir::Vertical => self.area.x,
            SplitDir::Horizontal => self.area.y,
        }
    }
}

#[derive(Default)]
struct Geometry {
    leaves: Vec<(PaneId, Rect)>,
    splits: Vec<SplitInfo>,
}

impl Geometry {
    fn walk(&mut self, node: &Node, area: Rect) {
        match node {
            Node::Leaf(id) => self.leaves.push((*id, area)),
            Node::Split { dir, ratio, a, b } => {
                let (ra, gutter, rb) = divide(area, *dir, *ratio);
                self.splits.push(SplitInfo {
                    dir: *dir,
                    area,
                    gutter,
                });
                self.walk(a, ra);
                self.walk(b, rb);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    root: Node,
    zoom: Option<PaneId>,
}

impl Layout {
    pub fn new(root: PaneId) -> Self {
        Self {
            root: Node::Leaf(root),
            zoom: None,
        }
    }

    pub fn len(&self) -> usize {
        self.root.count()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn contains(&self, id: PaneId) -> bool {
        self.root.contains(id)
    }

    /// Depth-first, first child before second child (left-to-right / top-to-bottom).
    pub fn panes(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.root.collect_leaves(&mut out);
        out
    }

    /// Splits `target`; the new pane becomes the second child (right / below).
    /// Clears zoom so the new pane is visible. False if `target` is missing or
    /// `new_id` already exists.
    pub fn split(&mut self, target: PaneId, dir: SplitDir, new_id: PaneId) -> bool {
        if self.contains(new_id) || !self.root.split_leaf(target, dir, new_id) {
            return false;
        }
        self.zoom = None;
        true
    }

    /// Removes a pane; its sibling subtree takes the parent's place. False if
    /// missing or it is the only pane.
    pub fn remove(&mut self, id: PaneId) -> bool {
        if !self.root.remove_leaf(id) {
            return false;
        }
        if self.zoom == Some(id) || self.len() == 1 {
            self.zoom = None;
        }
        true
    }

    pub fn zoomed(&self) -> Option<PaneId> {
        self.zoom
    }

    /// Ignored (cleared) if `id` is not in the tree or there is only one pane.
    pub fn set_zoom(&mut self, id: Option<PaneId>) {
        self.zoom = id.filter(|&id| self.len() > 1 && self.contains(id));
    }

    /// Returns whether `id` is zoomed afterwards. No-op for unknown ids and single-pane layouts.
    pub fn toggle_zoom(&mut self, id: PaneId) -> bool {
        if self.len() < 2 || !self.contains(id) {
            return false;
        }
        self.zoom = if self.zoom == Some(id) {
            None
        } else {
            Some(id)
        };
        self.zoom.is_some()
    }

    fn geometry(&self, area: Rect) -> Geometry {
        let mut geo = Geometry::default();
        geo.walk(&self.root, area.sanitized());
        geo
    }

    /// One entry per pane in `panes()` order. While zoomed the zoomed pane gets
    /// `area` and every other pane gets `None`. Rects exclude the divider
    /// gutters and tile `area` together with them.
    pub fn frames(&self, area: Rect) -> Vec<(PaneId, Option<Rect>)> {
        if let Some(zoomed) = self.zoom {
            let area = area.sanitized();
            return self
                .panes()
                .into_iter()
                .map(|id| (id, (id == zoomed).then_some(area)))
                .collect();
        }
        self.geometry(area)
            .leaves
            .into_iter()
            .map(|(id, rect)| (id, Some(rect)))
            .collect()
    }

    /// The visible pane under a point, if any (gutters belong to no pane).
    pub fn pane_at(&self, area: Rect, x: f64, y: f64) -> Option<PaneId> {
        self.frames(area)
            .into_iter()
            .find_map(|(id, rect)| rect.filter(|r| r.contains(x, y)).map(|_| id))
    }

    /// Divider gutters in id order; empty while zoomed.
    pub fn dividers(&self, area: Rect) -> Vec<Divider> {
        if self.zoom.is_some() {
            return Vec::new();
        }
        self.geometry(area)
            .splits
            .into_iter()
            .enumerate()
            .map(|(i, s)| Divider {
                id: DividerId(i),
                dir: s.dir,
                rect: s.gutter,
            })
            .collect()
    }

    /// Divider whose gutter, expanded by `slop` px on each side, contains the
    /// point. The nearest gutter centre wins; later (topmost) dividers win ties.
    pub fn hit_divider(&self, area: Rect, x: f32, y: f32, slop: f32) -> Option<DividerId> {
        let slop = if slop.is_finite() { slop.max(0.0) } else { 0.0 };
        let distance = |d: &Divider| {
            let (cx, cy) = d.rect.center();
            match d.dir {
                SplitDir::Vertical => (x - cx).abs(),
                SplitDir::Horizontal => (y - cy).abs(),
            }
        };
        self.dividers(area)
            .into_iter()
            .filter(|d| d.rect.expanded(slop).contains(f64::from(x), f64::from(y)))
            .max_by(|p, q| distance(q).total_cmp(&distance(p)))
            .map(|d| d.id)
    }

    fn split_fields(&mut self, id: DividerId) -> Option<(&mut SplitDir, &mut f32)> {
        let mut n = id.0;
        match self.root.nth_split_mut(&mut n)? {
            Node::Split { dir, ratio, .. } => Some((dir, ratio)),
            Node::Leaf(_) => None,
        }
    }

    /// Drags a divider so it follows the pointer (x for Vertical, y for
    /// Horizontal), keeping at least `MIN_PANE_PX` on both sides. Nodes too
    /// small for that are forced to 0.5. Non-finite pointer coordinates leave
    /// the ratio unchanged. Returns false if `id` is invalid.
    pub fn drag_divider(&mut self, area: Rect, id: DividerId, x: f32, y: f32) -> bool {
        let geo = self.geometry(area);
        let Some(info) = geo.splits.get(id.0) else {
            return false;
        };
        let pointer = match info.dir {
            SplitDir::Vertical => x,
            SplitDir::Horizontal => y,
        };
        if pointer.is_finite() {
            let ratio = ratio_for_pos(info.extent(), pointer - info.origin());
            if let Some((_, r)) = self.split_fields(id) {
                *r = ratio;
            }
        }
        true
    }

    pub fn ratio(&self, id: DividerId) -> Option<f32> {
        let mut splits = Vec::new();
        self.root.collect_splits(&mut splits);
        splits.get(id.0).map(|&(_, ratio)| ratio)
    }

    /// Clamps to 0.05..=0.95. Returns false for an invalid id or non-finite ratio.
    pub fn set_ratio(&mut self, id: DividerId, ratio: f32) -> bool {
        if !ratio.is_finite() {
            return false;
        }
        match self.split_fields(id) {
            Some((_, r)) => {
                *r = ratio.clamp(RATIO_MIN, RATIO_MAX);
                true
            }
            None => false,
        }
    }

    /// Resets ratios so every pane in a run of same-direction splits gets an equal share.
    pub fn equalize(&mut self) {
        self.root.equalize();
    }

    /// Geometric neighbour: among panes adjacent in `dir`, the one with the
    /// greatest overlap on the orthogonal axis; ties go to the pane nearest
    /// `from`'s centre. Ignores zoom so callers can use it to leave zoom.
    pub fn neighbor(&self, area: Rect, from: PaneId, dir: Direction) -> Option<PaneId> {
        struct Candidate {
            id: PaneId,
            gap: f32,
            overlap: f32,
            offset: f32,
        }
        fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
            a1.min(b1) - a0.max(b0)
        }

        let geo = self.geometry(area);
        let origin = geo.leaves.iter().find(|(id, _)| *id == from)?.1;
        let (cx, cy) = origin.center();
        let mut candidates: Vec<Candidate> = geo
            .leaves
            .iter()
            .filter(|(id, _)| *id != from)
            .filter_map(|&(id, r)| {
                let across_y = overlap(origin.y, origin.bottom(), r.y, r.bottom());
                let across_x = overlap(origin.x, origin.right(), r.x, r.right());
                let (rcx, rcy) = r.center();
                let (gap, overlap, offset) = match dir {
                    Direction::Right => (r.x - origin.right(), across_y, (rcy - cy).abs()),
                    Direction::Left => (origin.x - r.right(), across_y, (rcy - cy).abs()),
                    Direction::Down => (r.y - origin.bottom(), across_x, (rcx - cx).abs()),
                    Direction::Up => (origin.y - r.bottom(), across_x, (rcx - cx).abs()),
                };
                (gap >= -EPS && overlap > EPS).then_some(Candidate {
                    id,
                    gap,
                    overlap,
                    offset,
                })
            })
            .collect();

        let nearest = candidates
            .iter()
            .map(|c| c.gap)
            .fold(f32::INFINITY, f32::min);
        candidates.retain(|c| c.gap <= nearest + TIE_PX);
        let best = candidates.iter().map(|c| c.overlap).fold(0.0, f32::max);
        candidates
            .into_iter()
            .filter(|c| c.overlap >= best - TIE_PX)
            .min_by(|p, q| p.offset.total_cmp(&q.offset))
            .map(|c| c.id)
    }

    /// Exchanges two leaf positions (ratios unchanged). Swapping a pane with
    /// itself succeeds without change; false if either is missing.
    pub fn swap(&mut self, a: PaneId, b: PaneId) -> bool {
        if !self.contains(a) || !self.contains(b) {
            return false;
        }
        if a != b {
            self.root.swap_leaves(a, b);
        }
        true
    }

    /// Moves the edge of `id` facing `dir` by `amount_px` (positive grows the
    /// pane, negative shrinks it). That edge is the divider of the nearest
    /// ancestor split on the matching axis where `id` lies on the opposite
    /// side, so panes that cannot grow that way at one level walk up to the
    /// next. Clamped like `drag_divider`. False if no such ancestor exists or
    /// `amount_px` is not finite.
    pub fn resize_pane(&mut self, area: Rect, id: PaneId, dir: Direction, amount_px: f32) -> bool {
        if !amount_px.is_finite() {
            return false;
        }
        let Some(path) = self.root.path_to(id) else {
            return false;
        };
        let geo = self.geometry(area);
        let (axis, edge_is_after) = match dir {
            Direction::Right => (SplitDir::Vertical, true),
            Direction::Left => (SplitDir::Vertical, false),
            Direction::Down => (SplitDir::Horizontal, true),
            Direction::Up => (SplitDir::Horizontal, false),
        };
        let Some(&(index, _)) = path
            .iter()
            .rev()
            .find(|&&(i, in_first)| geo.splits[i].dir == axis && in_first == edge_is_after)
        else {
            return false;
        };
        let info = &geo.splits[index];
        let delta = if edge_is_after { amount_px } else { -amount_px };
        let ratio = ratio_for_pos(info.extent(), info.pos() + delta);
        if let Some((_, r)) = self.split_fields(DividerId(index)) {
            *r = ratio;
        }
        true
    }

    /// Flips the direction of the split that is the direct parent of `id`.
    /// False if `id` is missing or has no parent.
    pub fn rotate_parent(&mut self, id: PaneId) -> bool {
        let Some(&(index, _)) = self.root.path_to(id).as_ref().and_then(|p| p.last()) else {
            return false;
        };
        match self.split_fields(DividerId(index)) {
            Some((dir, _)) => {
                *dir = dir.flipped();
                true
            }
            None => false,
        }
    }

    /// `Leaf.pane` is the index into `order`; unknown ids map to 0.
    pub fn to_saved(&self, order: &[PaneId]) -> SavedNode {
        self.root.to_saved(order)
    }

    /// `ids[i]` is the live pane for saved index `i`. Ratios are sanitized.
    /// `None` on out-of-range or duplicate indexes (or duplicate live ids) and
    /// on absurdly deep trees.
    pub fn from_saved(node: &SavedNode, ids: &[PaneId]) -> Option<Layout> {
        let root = Node::from_saved(node, ids, &mut HashSet::new(), 0)?;
        Some(Layout { root, zoom: None })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SavedNode {
    Leaf {
        pane: usize,
    },
    Split {
        dir: SplitDir,
        ratio: f32,
        a: Box<SavedNode>,
        b: Box<SavedNode>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    use SplitDir::{Horizontal, Vertical};

    const AREA: Rect = Rect::new(0.0, 0.0, 1000.0, 600.0);

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    fn approx_rect(r: Rect, x: f32, y: f32, w: f32, h: f32) -> bool {
        approx(r.x, x) && approx(r.y, y) && approx(r.w, w) && approx(r.h, h)
    }

    fn rect_of(layout: &Layout, area: Rect, id: PaneId) -> Rect {
        layout
            .frames(area)
            .into_iter()
            .find(|(p, _)| *p == id)
            .and_then(|(_, r)| r)
            .expect("pane has a visible rect")
    }

    fn intersects(a: Rect, b: Rect) -> bool {
        a.x < b.right() - 0.01
            && b.x < a.right() - 0.01
            && a.y < b.bottom() - 0.01
            && b.y < a.bottom() - 0.01
    }

    /// Panes and gutters stay inside `area`, never overlap and cover it completely.
    fn assert_tiles(layout: &Layout, area: Rect) {
        let mut rects: Vec<Rect> = layout
            .frames(area)
            .into_iter()
            .map(|(_, r)| r.expect("not zoomed"))
            .collect();
        rects.extend(layout.dividers(area).into_iter().map(|d| d.rect));
        let mut covered = 0.0;
        for (i, r) in rects.iter().enumerate() {
            assert!(r.w >= 0.0 && r.h >= 0.0, "negative size {r:?}");
            assert!(
                r.x >= area.x - 0.01
                    && r.y >= area.y - 0.01
                    && r.right() <= area.right() + 0.01
                    && r.bottom() <= area.bottom() + 0.01,
                "{r:?} outside {area:?}"
            );
            for other in &rects[i + 1..] {
                assert!(!intersects(*r, *other), "{r:?} overlaps {other:?}");
            }
            covered += f64::from(r.w) * f64::from(r.h);
        }
        let total = f64::from(area.w) * f64::from(area.h);
        assert!(
            (covered - total).abs() <= total * 1e-4 + 0.01,
            "covered {covered} of {total}"
        );
    }

    fn three_across() -> Layout {
        let mut l = Layout::new(1);
        assert!(l.split(1, Vertical, 2));
        assert!(l.split(2, Vertical, 3));
        l
    }

    /// A | (B over C)
    fn l_shape() -> Layout {
        let mut l = Layout::new(1);
        assert!(l.split(1, Vertical, 2));
        assert!(l.split(2, Horizontal, 3));
        l
    }

    /// (1 | 2) over (3 | 4)
    fn grid() -> Layout {
        let mut l = Layout::new(1);
        assert!(l.split(1, Horizontal, 3));
        assert!(l.split(1, Vertical, 2));
        assert!(l.split(3, Vertical, 4));
        l
    }

    #[test]
    fn rect_contains_is_half_open() {
        let r = Rect::new(10.0, 20.0, 30.0, 40.0);
        assert!(r.contains(10.0, 20.0));
        assert!(r.contains(39.9, 59.9));
        assert!(!r.contains(40.0, 30.0));
        assert!(!r.contains(20.0, 60.0));
        assert!(!r.contains(9.9, 30.0));
        assert!(!r.contains(f64::NAN, 30.0));
        assert_eq!(r.center(), (25.0, 40.0));
    }

    #[test]
    fn single_pane_fills_area() {
        let l = Layout::new(7);
        let area = Rect::new(5.0, 9.0, 300.0, 200.0);
        assert_eq!(l.len(), 1);
        assert!(!l.is_empty());
        assert_eq!(l.frames(area), vec![(7, Some(area))]);
        assert!(l.dividers(area).is_empty());
    }

    #[test]
    fn vertical_split_matches_legacy_formula() {
        let mut l = Layout::new(1);
        assert!(l.split(1, Vertical, 2));
        let area = Rect::new(0.0, 30.0, 801.0, 500.0);
        let half = (801.0f32 / 2.0).floor();
        assert_eq!(
            rect_of(&l, area, 1),
            Rect::new(0.0, 30.0, half - 1.0, 500.0)
        );
        assert_eq!(
            rect_of(&l, area, 2),
            Rect::new(half + 1.0, 30.0, 801.0 - half - 1.0, 500.0)
        );
        let d = l.dividers(area);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].rect, Rect::new(half - 1.0, 30.0, 2.0, 500.0));
        assert_eq!(d[0].dir, Vertical);
    }

    #[test]
    fn horizontal_split_matches_legacy_formula() {
        let mut l = Layout::new(1);
        assert!(l.split(1, Horizontal, 2));
        let area = Rect::new(0.0, 30.0, 800.0, 501.0);
        let half = (501.0f32 / 2.0).floor();
        assert_eq!(
            rect_of(&l, area, 1),
            Rect::new(0.0, 30.0, 800.0, half - 1.0)
        );
        assert_eq!(
            rect_of(&l, area, 2),
            Rect::new(0.0, 30.0 + half + 1.0, 800.0, 501.0 - half - 1.0)
        );
        assert_eq!(
            l.dividers(area)[0].rect,
            Rect::new(0.0, 30.0 + half - 1.0, 800.0, 2.0)
        );
    }

    #[test]
    fn split_adds_second_child_in_order() {
        let mut l = Layout::new(1);
        assert!(l.split(1, Vertical, 2));
        assert!(l.split(1, Horizontal, 3));
        assert_eq!(l.panes(), vec![1, 3, 2]);
        assert_eq!(l.len(), 3);
        assert!(l.contains(3) && !l.contains(9));
    }

    #[test]
    fn split_rejects_missing_target_and_duplicate_id() {
        let mut l = Layout::new(1);
        assert!(!l.split(9, Vertical, 2));
        assert!(!l.split(1, Vertical, 1));
        assert!(l.split(1, Vertical, 2));
        assert!(!l.split(2, Horizontal, 1));
        assert!(!l.split(2, Horizontal, 2));
        assert_eq!(l.panes(), vec![1, 2]);
    }

    #[test]
    fn nested_layouts_tile_the_area() {
        let area = Rect::new(12.0, 34.0, 1001.0, 677.0);
        for l in [three_across(), l_shape(), grid()] {
            assert_tiles(&l, area);
        }
        let mut four = three_across();
        assert!(four.split(1, Horizontal, 4));
        assert_eq!(four.len(), 4);
        assert_tiles(&four, area);
    }

    #[test]
    fn grid_layout_places_panes_in_quadrants() {
        let l = grid();
        assert_eq!(l.panes(), vec![1, 2, 3, 4]);
        let (a, b) = (rect_of(&l, AREA, 1), rect_of(&l, AREA, 2));
        let (c, d) = (rect_of(&l, AREA, 3), rect_of(&l, AREA, 4));
        assert!(a.right() <= b.x && c.right() <= d.x);
        assert!(a.bottom() <= c.y && b.bottom() <= d.y);
        assert!(approx(a.x, 0.0) && approx(d.right(), 1000.0) && approx(d.bottom(), 600.0));
    }

    #[test]
    fn zoom_hides_other_panes_and_dividers() {
        let mut l = three_across();
        l.set_zoom(Some(2));
        assert_eq!(l.zoomed(), Some(2));
        let frames = l.frames(AREA);
        assert_eq!(frames, vec![(1, None), (2, Some(AREA)), (3, None)]);
        assert!(l.dividers(AREA).is_empty());
        assert_eq!(l.hit_divider(AREA, 500.0, 300.0, 50.0), None);
        l.set_zoom(None);
        assert!(l.frames(AREA).iter().all(|(_, r)| r.is_some()));
        assert_eq!(l.dividers(AREA).len(), 2);
    }

    #[test]
    fn zoom_rules() {
        let mut single = Layout::new(1);
        single.set_zoom(Some(1));
        assert_eq!(single.zoomed(), None);
        assert!(!single.toggle_zoom(1));

        let mut l = three_across();
        l.set_zoom(Some(99));
        assert_eq!(l.zoomed(), None);
        assert!(!l.toggle_zoom(99));
        assert!(l.toggle_zoom(2));
        assert!(l.toggle_zoom(3));
        assert_eq!(l.zoomed(), Some(3));
        assert!(!l.toggle_zoom(3));
        assert_eq!(l.zoomed(), None);
        l.set_zoom(Some(1));
        l.set_zoom(Some(99));
        assert_eq!(l.zoomed(), None);
    }

    #[test]
    fn zoom_clears_on_remove_split_and_collapse() {
        let mut l = three_across();
        l.set_zoom(Some(2));
        assert!(l.remove(1));
        assert_eq!(l.zoomed(), Some(2));
        assert!(l.remove(2));
        assert_eq!(l.zoomed(), None);

        let mut l = three_across();
        l.set_zoom(Some(2));
        assert!(l.remove(2));
        assert_eq!(l.zoomed(), None);

        let mut l = Layout::new(1);
        assert!(l.split(1, Vertical, 2));
        l.set_zoom(Some(1));
        assert!(l.split(1, Horizontal, 3));
        assert_eq!(l.zoomed(), None);
        assert!(l.frames(AREA).iter().all(|(_, r)| r.is_some()));
    }

    #[test]
    fn divider_ids_follow_depth_first_order() {
        let l = l_shape();
        let d = l.dividers(AREA);
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].id, d[0].dir), (DividerId(0), Vertical));
        assert_eq!((d[1].id, d[1].dir), (DividerId(1), Horizontal));
        let right = rect_of(&l, AREA, 2);
        assert!(approx(d[1].rect.x, right.x) && approx(d[1].rect.w, right.w));
        assert!(approx(d[1].rect.h, 2.0));
    }

    #[test]
    fn hit_divider_respects_slop() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        let gutter = l.dividers(AREA)[0].rect;
        let mid = gutter.y + 10.0;
        assert_eq!(
            l.hit_divider(AREA, gutter.x + 1.0, mid, 0.0),
            Some(DividerId(0))
        );
        assert_eq!(l.hit_divider(AREA, gutter.x - 3.0, mid, 0.0), None);
        assert_eq!(
            l.hit_divider(AREA, gutter.x - 3.0, mid, 4.0),
            Some(DividerId(0))
        );
        assert_eq!(
            l.hit_divider(AREA, gutter.x + 5.0, mid, 4.0),
            Some(DividerId(0))
        );
        assert_eq!(l.hit_divider(AREA, gutter.x + 6.0, mid, 4.0), None);
        assert_eq!(l.hit_divider(AREA, gutter.x, 700.0, 4.0), None);
        assert_eq!(l.hit_divider(AREA, f32::NAN, 0.0, 4.0), None);
        assert_eq!(
            l.hit_divider(AREA, gutter.x, mid, f32::NAN),
            Some(DividerId(0))
        );
    }

    #[test]
    fn hit_divider_prefers_nearest_gutter_centre() {
        let l = three_across();
        let d = l.dividers(AREA);
        let (c0, c1) = (d[0].rect.center().0, d[1].rect.center().0);
        assert!(c0 < c1);
        let x = c1 - 30.0;
        assert_eq!(l.hit_divider(AREA, x, 100.0, 400.0), Some(DividerId(1)));
        let x = c0 + 30.0;
        assert_eq!(l.hit_divider(AREA, x, 100.0, 400.0), Some(DividerId(0)));
    }

    #[test]
    fn hit_divider_horizontal_inside_nested_node() {
        let l = l_shape();
        let d = l.dividers(AREA)[1].rect;
        let (cx, cy) = d.center();
        assert_eq!(l.hit_divider(AREA, cx, cy, 2.0), Some(DividerId(1)));
        // Same height but over the left pane: no divider there.
        assert_eq!(l.hit_divider(AREA, 100.0, cy, 2.0), None);
    }

    #[test]
    fn drag_follows_pointer() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        assert!(l.drag_divider(AREA, DividerId(0), 300.0, 5.0));
        let left = rect_of(&l, AREA, 1);
        assert!(approx_rect(left, 0.0, 0.0, 299.0, 600.0));
        assert!(approx(l.dividers(AREA)[0].rect.center().0, 300.0));

        let mut h = Layout::new(1);
        h.split(1, Horizontal, 2);
        assert!(h.drag_divider(AREA, DividerId(0), 5.0, 421.7));
        assert!(approx(h.dividers(AREA)[0].rect.center().1, 421.0));
    }

    #[test]
    fn drag_respects_offset_areas() {
        let area = Rect::new(100.0, 50.0, 801.0, 400.0);
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        assert!(l.drag_divider(area, DividerId(0), 400.0, 0.0));
        assert!(approx(l.dividers(area)[0].rect.center().0, 400.0));
        assert!(approx(rect_of(&l, area, 1).w, 299.0));
    }

    #[test]
    fn drag_clamps_to_min_pane_on_both_sides() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        assert!(l.drag_divider(AREA, DividerId(0), -500.0, 0.0));
        assert!(approx(rect_of(&l, AREA, 1).w, MIN_PANE_PX));
        assert!(l.drag_divider(AREA, DividerId(0), 5000.0, 0.0));
        assert!(approx(rect_of(&l, AREA, 2).w, MIN_PANE_PX));
        assert_tiles(&l, AREA);

        let mut h = Layout::new(1);
        h.split(1, Horizontal, 2);
        assert!(h.drag_divider(AREA, DividerId(0), 0.0, -10.0));
        assert!(approx(rect_of(&h, AREA, 1).h, MIN_PANE_PX));
        assert!(h.drag_divider(AREA, DividerId(0), 0.0, 1e9));
        assert!(approx(rect_of(&h, AREA, 2).h, MIN_PANE_PX));
    }

    #[test]
    fn drag_small_node_forces_half() {
        let small = Rect::new(0.0, 0.0, 2.0 * MIN_PANE_PX + DIVIDER_PX - 1.0, 300.0);
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        l.set_ratio(DividerId(0), 0.2);
        assert!(l.drag_divider(small, DividerId(0), 10.0, 0.0));
        assert_eq!(l.ratio(DividerId(0)), Some(DEFAULT_RATIO));
    }

    #[test]
    fn drag_inner_divider_is_relative_to_its_node() {
        let mut l = three_across();
        let inner = l.dividers(AREA)[1].rect;
        let pointer = inner.center().0 + 100.0;
        assert!(l.drag_divider(AREA, DividerId(1), pointer, 0.0));
        let moved = l.dividers(AREA)[1].rect;
        assert!(approx(moved.center().0, pointer));
        assert_tiles(&l, AREA);
    }

    #[test]
    fn drag_invalid_inputs_are_safe() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        let before = l.clone();
        assert!(!l.drag_divider(AREA, DividerId(5), 100.0, 100.0));
        assert!(l.drag_divider(AREA, DividerId(0), f32::NAN, f32::NAN));
        assert!(l.drag_divider(AREA, DividerId(0), f32::INFINITY, 0.0));
        assert_eq!(l, before);
        let mut single = Layout::new(1);
        assert!(!single.drag_divider(AREA, DividerId(0), 1.0, 1.0));
    }

    #[test]
    fn ratio_accessors_and_clamping() {
        let mut l = three_across();
        assert_eq!(l.ratio(DividerId(0)), Some(DEFAULT_RATIO));
        assert_eq!(l.ratio(DividerId(2)), None);
        assert!(l.set_ratio(DividerId(1), 0.9999));
        assert_eq!(l.ratio(DividerId(1)), Some(0.95));
        assert!(l.set_ratio(DividerId(1), -3.0));
        assert_eq!(l.ratio(DividerId(1)), Some(0.05));
        assert!(l.set_ratio(DividerId(0), 0.3));
        assert_eq!(l.ratio(DividerId(0)), Some(0.3));
        assert!(!l.set_ratio(DividerId(0), f32::NAN));
        assert!(!l.set_ratio(DividerId(7), 0.5));
        assert_eq!(l.ratio(DividerId(0)), Some(0.3));
    }

    #[test]
    fn extreme_ratios_still_keep_min_pane_size() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        l.set_ratio(DividerId(0), 0.05);
        assert!(rect_of(&l, AREA, 1).w >= MIN_PANE_PX - 0.01);
        l.set_ratio(DividerId(0), 0.95);
        assert!(rect_of(&l, AREA, 2).w >= MIN_PANE_PX - 0.01);
        assert_tiles(&l, AREA);
    }

    #[test]
    fn tiny_areas_stay_centred_and_tile() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        l.set_ratio(DividerId(0), 0.05);
        let tiny = Rect::new(0.0, 0.0, 100.0, 50.0);
        assert_eq!(rect_of(&l, tiny, 1), Rect::new(0.0, 0.0, 49.0, 50.0));
        assert_eq!(rect_of(&l, tiny, 2), Rect::new(51.0, 0.0, 49.0, 50.0));
        assert_tiles(&l, tiny);
        for w in [0.0, 0.5, 1.0, 2.0, 3.0, 7.0] {
            assert_tiles(&l, Rect::new(4.0, 4.0, w, w));
        }
    }

    #[test]
    fn equalize_gives_side_by_side_panes_equal_shares() {
        let mut l = three_across();
        l.set_ratio(DividerId(0), 0.8);
        l.set_ratio(DividerId(1), 0.2);
        l.equalize();
        assert!(approx(l.ratio(DividerId(0)).unwrap(), 1.0 / 3.0));
        assert!(approx(l.ratio(DividerId(1)).unwrap(), 0.5));
        let area = Rect::new(0.0, 0.0, 904.0, 400.0);
        let widths: Vec<f32> = [1, 2, 3].iter().map(|&p| rect_of(&l, area, p).w).collect();
        for w in &widths {
            assert!((w - 300.0).abs() <= 3.0, "{widths:?}");
        }
    }

    #[test]
    fn equalize_handles_left_leaning_and_mixed_directions() {
        // (((1 | 5) | 4) | 3) | 2
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        l.split(1, Vertical, 3);
        l.split(1, Vertical, 4);
        l.split(1, Vertical, 5);
        l.equalize();
        let ratios: Vec<f32> = (0..4).map(|i| l.ratio(DividerId(i)).unwrap()).collect();
        for (got, want) in ratios.iter().zip([0.8, 0.75, 2.0 / 3.0, 0.5]) {
            assert!(approx(*got, want), "{ratios:?}");
        }
        // Opposite-direction children count as one weighted leaf.
        let mut m = l_shape();
        m.set_ratio(DividerId(0), 0.8);
        m.set_ratio(DividerId(1), 0.1);
        m.equalize();
        assert_eq!(m.ratio(DividerId(0)), Some(0.5));
        assert_eq!(m.ratio(DividerId(1)), Some(0.5));
    }

    #[test]
    fn equalize_chain_of_four() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        l.split(2, Vertical, 3);
        l.split(3, Vertical, 4);
        l.equalize();
        let area = Rect::new(0.0, 0.0, 1206.0, 300.0);
        for p in 1..=4 {
            assert!((rect_of(&l, area, p).w - 300.0).abs() <= 4.0);
        }
    }

    #[test]
    fn neighbor_in_two_by_two_grid() {
        let l = grid();
        let n = |from, dir| l.neighbor(AREA, from, dir);
        assert_eq!(n(1, Direction::Right), Some(2));
        assert_eq!(n(1, Direction::Down), Some(3));
        assert_eq!(n(4, Direction::Left), Some(3));
        assert_eq!(n(4, Direction::Up), Some(2));
        assert_eq!(n(2, Direction::Down), Some(4));
        assert_eq!(n(3, Direction::Up), Some(1));
        assert_eq!(n(1, Direction::Left), None);
        assert_eq!(n(1, Direction::Up), None);
        assert_eq!(n(4, Direction::Right), None);
        assert_eq!(n(4, Direction::Down), None);
    }

    #[test]
    fn neighbor_in_l_shape() {
        let l = l_shape();
        let n = |from, dir| l.neighbor(AREA, from, dir);
        assert_eq!(n(2, Direction::Left), Some(1));
        assert_eq!(n(3, Direction::Left), Some(1));
        assert_eq!(n(3, Direction::Up), Some(2));
        assert_eq!(n(2, Direction::Down), Some(3));
        assert_eq!(n(2, Direction::Right), None);
        assert_eq!(n(1, Direction::Up), None);
        // Equal overlap: either neighbour is acceptable, but it must be one of them.
        assert!(matches!(n(1, Direction::Right), Some(2 | 3)));
    }

    #[test]
    fn neighbor_prefers_greater_overlap() {
        let mut l = l_shape();
        l.set_ratio(DividerId(1), 0.7);
        assert_eq!(l.neighbor(AREA, 1, Direction::Right), Some(2));
        l.set_ratio(DividerId(1), 0.3);
        assert_eq!(l.neighbor(AREA, 1, Direction::Right), Some(3));
    }

    #[test]
    fn neighbor_skips_non_adjacent_panes() {
        let l = three_across();
        assert_eq!(l.neighbor(AREA, 1, Direction::Right), Some(2));
        assert_eq!(l.neighbor(AREA, 3, Direction::Left), Some(2));
        assert_eq!(l.neighbor(AREA, 2, Direction::Left), Some(1));
        assert_eq!(l.neighbor(AREA, 9, Direction::Left), None);
        assert_eq!(Layout::new(1).neighbor(AREA, 1, Direction::Left), None);
    }

    #[test]
    fn neighbor_ignores_zoom() {
        let mut l = grid();
        l.set_zoom(Some(1));
        assert_eq!(l.neighbor(AREA, 1, Direction::Right), Some(2));
        assert_eq!(l.neighbor(AREA, 1, Direction::Down), Some(3));
    }

    #[test]
    fn remove_collapses_middle_of_three() {
        let mut l = three_across();
        assert!(l.remove(2));
        assert_eq!(l.panes(), vec![1, 3]);
        assert_eq!(l.len(), 2);
        assert_tiles(&l, AREA);
        assert!(approx(rect_of(&l, AREA, 1).w, 499.0));
    }

    #[test]
    fn remove_edge_cases() {
        let mut l = Layout::new(1);
        assert!(!l.remove(1));
        assert!(!l.remove(5));
        l.split(1, Vertical, 2);
        assert!(!l.remove(5));
        assert!(l.remove(1));
        assert_eq!(l.panes(), vec![2]);
        assert!(!l.remove(2));
        assert_eq!(rect_of(&l, AREA, 2), AREA);
    }

    #[test]
    fn remove_promotes_sibling_subtree() {
        let mut l = grid();
        assert!(l.remove(3));
        assert_eq!(l.panes(), vec![1, 2, 4]);
        assert_eq!(l.neighbor(AREA, 1, Direction::Right), Some(2));
        assert_eq!(l.neighbor(AREA, 4, Direction::Up), Some(1));
        assert_tiles(&l, AREA);
    }

    #[test]
    fn swap_exchanges_positions_and_keeps_ratios() {
        let mut l = l_shape();
        l.set_ratio(DividerId(0), 0.3);
        let (a, b) = (rect_of(&l, AREA, 1), rect_of(&l, AREA, 3));
        assert!(l.swap(1, 3));
        assert_eq!(l.panes(), vec![3, 2, 1]);
        assert_eq!(rect_of(&l, AREA, 3), a);
        assert_eq!(rect_of(&l, AREA, 1), b);
        assert_eq!(l.ratio(DividerId(0)), Some(0.3));
        assert!(l.swap(2, 2));
        assert!(!l.swap(1, 9));
        assert!(!l.swap(9, 1));
        assert_eq!(l.panes(), vec![3, 2, 1]);
    }

    #[test]
    fn swap_keeps_zoom_on_the_pane() {
        let mut l = grid();
        l.set_zoom(Some(1));
        assert!(l.swap(1, 4));
        assert_eq!(l.zoomed(), Some(1));
        assert_eq!(l.panes(), vec![4, 2, 3, 1]);
    }

    #[test]
    fn resize_pane_grows_and_shrinks() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        let before = rect_of(&l, AREA, 1).w;
        assert!(l.resize_pane(AREA, 1, Direction::Right, 50.0));
        assert!(approx(rect_of(&l, AREA, 1).w, before + 50.0));
        assert!(l.resize_pane(AREA, 1, Direction::Right, -20.0));
        assert!(approx(rect_of(&l, AREA, 1).w, before + 30.0));
        // The right pane grows by pulling its left edge.
        let right = rect_of(&l, AREA, 2).w;
        assert!(l.resize_pane(AREA, 2, Direction::Left, 40.0));
        assert!(approx(rect_of(&l, AREA, 2).w, right + 40.0));
        assert_tiles(&l, AREA);
    }

    #[test]
    fn resize_pane_vertical_axis() {
        let mut l = Layout::new(1);
        l.split(1, Horizontal, 2);
        let top = rect_of(&l, AREA, 1).h;
        assert!(l.resize_pane(AREA, 1, Direction::Down, 30.0));
        assert!(approx(rect_of(&l, AREA, 1).h, top + 30.0));
        assert!(l.resize_pane(AREA, 2, Direction::Up, 10.0));
        assert!(approx(rect_of(&l, AREA, 1).h, top + 20.0));
    }

    #[test]
    fn resize_pane_walks_up_ancestors() {
        let mut l = three_across();
        let root_gutter = l.dividers(AREA)[0].rect.x;
        // Pane 2 is the first child of the inner split: its right edge is the inner divider.
        let inner_gutter = l.dividers(AREA)[1].rect.x;
        assert!(l.resize_pane(AREA, 2, Direction::Right, 25.0));
        assert!(approx(l.dividers(AREA)[1].rect.x, inner_gutter + 25.0));
        assert!(approx(l.dividers(AREA)[0].rect.x, root_gutter));
        // Growing 2 to the left skips the inner split and moves the root divider.
        assert!(l.resize_pane(AREA, 2, Direction::Left, 25.0));
        assert!(approx(l.dividers(AREA)[0].rect.x, root_gutter - 25.0));
        assert_tiles(&l, AREA);
    }

    #[test]
    fn resize_pane_fails_without_matching_ancestor() {
        let mut l = three_across();
        let before = l.clone();
        assert!(!l.resize_pane(AREA, 3, Direction::Right, 10.0));
        assert!(!l.resize_pane(AREA, 1, Direction::Left, 10.0));
        assert!(!l.resize_pane(AREA, 2, Direction::Up, 10.0));
        assert!(!l.resize_pane(AREA, 9, Direction::Right, 10.0));
        assert!(!l.resize_pane(AREA, 1, Direction::Right, f32::NAN));
        assert!(!Layout::new(1).resize_pane(AREA, 1, Direction::Right, 10.0));
        assert_eq!(l, before);
    }

    #[test]
    fn resize_pane_clamps_like_drag() {
        let mut l = Layout::new(1);
        l.split(1, Vertical, 2);
        assert!(l.resize_pane(AREA, 1, Direction::Right, 10_000.0));
        assert!(approx(rect_of(&l, AREA, 2).w, MIN_PANE_PX));
        assert!(l.resize_pane(AREA, 1, Direction::Right, -10_000.0));
        assert!(approx(rect_of(&l, AREA, 1).w, MIN_PANE_PX));
        assert!(!l.resize_pane(AREA, 1, Direction::Right, f32::INFINITY));
    }

    #[test]
    fn rotate_parent_flips_direction() {
        let mut l = l_shape();
        assert!(l.rotate_parent(3));
        let d = l.dividers(AREA);
        assert_eq!(d[0].dir, Vertical);
        assert_eq!(d[1].dir, Vertical);
        assert_tiles(&l, AREA);
        assert!(l.rotate_parent(1));
        assert_eq!(l.dividers(AREA)[0].dir, Horizontal);
        assert!(!Layout::new(1).rotate_parent(1));
        assert!(!l.rotate_parent(9));
    }

    #[test]
    fn pane_at_hits_panes_but_not_gutters() {
        let l = l_shape();
        assert_eq!(l.pane_at(AREA, 10.0, 10.0), Some(1));
        let right = rect_of(&l, AREA, 3);
        assert_eq!(
            l.pane_at(AREA, f64::from(right.x) + 5.0, f64::from(right.y) + 5.0),
            Some(3)
        );
        let gutter = l.dividers(AREA)[0].rect;
        assert_eq!(l.pane_at(AREA, f64::from(gutter.x) + 1.0, 10.0), None);
        assert_eq!(l.pane_at(AREA, -1.0, 10.0), None);
        let mut z = l.clone();
        z.set_zoom(Some(2));
        assert_eq!(z.pane_at(AREA, 10.0, 10.0), Some(2));
    }

    #[test]
    fn saved_round_trip_through_json() {
        let tune = |l: &mut Layout| {
            l.set_ratio(DividerId(0), 0.35);
            l.set_ratio(DividerId(1), 0.6);
        };
        let mut expected = grid();
        tune(&mut expected);
        let mut live = Layout::new(10);
        live.split(10, Horizontal, 30);
        live.split(10, Vertical, 20);
        live.split(30, Vertical, 40);
        tune(&mut live);

        let json = serde_json::to_string(&live.to_saved(&[10, 20, 30, 40])).unwrap();
        assert!(json.contains(r#""type":"split""#) && json.contains(r#""dir":"horizontal""#));
        let saved: SavedNode = serde_json::from_str(&json).unwrap();
        let restored = Layout::from_saved(&saved, &[1, 2, 3, 4]).unwrap();
        assert_eq!(restored, expected);
    }

    #[test]
    fn saved_leaf_serialises_as_tagged_object() {
        let saved = Layout::new(5).to_saved(&[5]);
        assert_eq!(
            serde_json::to_string(&saved).unwrap(),
            r#"{"type":"leaf","pane":0}"#
        );
        let back: SavedNode = serde_json::from_str(r#"{"type":"leaf","pane":3}"#).unwrap();
        assert_eq!(back, SavedNode::Leaf { pane: 3 });
    }

    #[test]
    fn saved_round_trip_preserves_geometry() {
        let mut l = three_across();
        l.split(3, Horizontal, 4);
        l.drag_divider(AREA, DividerId(0), 250.0, 0.0);
        let order = l.panes();
        let restored = Layout::from_saved(&l.to_saved(&order), &order).unwrap();
        assert_eq!(restored, l);
        assert_eq!(restored.frames(AREA), l.frames(AREA));
        let remapped = Layout::from_saved(&l.to_saved(&order), &[11, 12, 13, 14]).unwrap();
        assert_eq!(remapped.panes(), vec![11, 12, 13, 14]);
    }

    #[test]
    fn to_saved_maps_unknown_ids_to_zero() {
        let l = three_across();
        let saved = l.to_saved(&[3, 2]);
        let SavedNode::Split { a, b, .. } = saved else {
            panic!("root is a split");
        };
        assert_eq!(*a, SavedNode::Leaf { pane: 0 });
        let SavedNode::Split {
            a: mid, b: last, ..
        } = *b
        else {
            panic!("inner split");
        };
        assert_eq!(*mid, SavedNode::Leaf { pane: 1 });
        assert_eq!(*last, SavedNode::Leaf { pane: 0 });
        assert_eq!(Layout::new(9).to_saved(&[]), SavedNode::Leaf { pane: 0 });
    }

    #[test]
    fn from_saved_rejects_bad_indexes() {
        let leaf = |pane| Box::new(SavedNode::Leaf { pane });
        let split = |a, b| SavedNode::Split {
            dir: Vertical,
            ratio: 0.5,
            a,
            b,
        };
        assert!(Layout::from_saved(&split(leaf(0), leaf(1)), &[1, 2]).is_some());
        assert!(Layout::from_saved(&split(leaf(0), leaf(2)), &[1, 2]).is_none());
        assert!(Layout::from_saved(&split(leaf(0), leaf(0)), &[1, 2]).is_none());
        assert!(Layout::from_saved(&split(leaf(0), leaf(1)), &[7, 7]).is_none());
        assert!(Layout::from_saved(&SavedNode::Leaf { pane: 0 }, &[]).is_none());
        assert!(Layout::from_saved(&SavedNode::Leaf { pane: usize::MAX }, &[1]).is_none());
        // Unused ids are fine.
        let l = Layout::from_saved(&SavedNode::Leaf { pane: 1 }, &[1, 2, 3]).unwrap();
        assert_eq!(l.panes(), vec![2]);
    }

    #[test]
    fn from_saved_sanitizes_ratios() {
        let leaf = |pane| Box::new(SavedNode::Leaf { pane });
        let ids = [1, 2];
        for (input, want) in [
            (f32::NAN, DEFAULT_RATIO),
            (f32::INFINITY, DEFAULT_RATIO),
            (f32::NEG_INFINITY, DEFAULT_RATIO),
            (-1.0, 0.05),
            (7.0, 0.95),
            (0.0, 0.05),
            (0.4, 0.4),
        ] {
            let node = SavedNode::Split {
                dir: Horizontal,
                ratio: input,
                a: leaf(0),
                b: leaf(1),
            };
            let l = Layout::from_saved(&node, &ids).unwrap();
            assert_eq!(l.ratio(DividerId(0)), Some(want), "input {input}");
        }
    }

    #[test]
    fn from_saved_rejects_pathologically_deep_trees() {
        let mut node = SavedNode::Leaf { pane: 0 };
        for i in 1..=MAX_SAVED_DEPTH + 5 {
            node = SavedNode::Split {
                dir: Vertical,
                ratio: 0.5,
                a: Box::new(node),
                b: Box::new(SavedNode::Leaf { pane: i }),
            };
        }
        let ids: Vec<PaneId> = (0..=(MAX_SAVED_DEPTH as u64 + 5)).collect();
        assert!(Layout::from_saved(&node, &ids).is_none());
    }

    #[test]
    fn saved_json_bad_input_is_an_error() {
        for bad in [
            "",
            "{}",
            r#"{"type":"leaf"}"#,
            r#"{"type":"leaf","pane":-1}"#,
            r#"{"type":"blob","pane":0}"#,
            r#"{"type":"split","dir":"diagonal","ratio":0.5,"a":{"type":"leaf","pane":0},"b":{"type":"leaf","pane":1}}"#,
            r#"{"type":"split","dir":"vertical","ratio":null,"a":{"type":"leaf","pane":0},"b":{"type":"leaf","pane":1}}"#,
            r#"{"type":"split","dir":"vertical","ratio":0.5,"a":{"type":"leaf","pane":0}}"#,
        ] {
            assert!(serde_json::from_str::<SavedNode>(bad).is_err(), "{bad}");
        }
        let ok = r#"{"type":"split","dir":"vertical","ratio":9.5,"a":{"type":"leaf","pane":0},"b":{"type":"leaf","pane":1}}"#;
        let node: SavedNode = serde_json::from_str(ok).unwrap();
        let l = Layout::from_saved(&node, &[4, 5]).unwrap();
        assert_eq!(l.ratio(DividerId(0)), Some(0.95));
    }

    #[test]
    fn degenerate_areas_never_panic() {
        let mut l = grid();
        l.split(2, Horizontal, 5);
        let nan = f32::NAN;
        let inf = f32::INFINITY;
        let areas = [
            Rect::new(0.0, 0.0, 0.0, 0.0),
            Rect::new(nan, nan, nan, nan),
            Rect::new(inf, -inf, inf, inf),
            Rect::new(10.0, 10.0, -50.0, -50.0),
            Rect::new(0.0, 0.0, f32::MAX, f32::MAX),
            Rect::new(0.0, 0.0, 1.0, 1.0),
            Rect::new(-5.0, -5.0, 3.0, 0.0),
        ];
        for area in areas {
            let frames = l.frames(area);
            assert_eq!(frames.len(), 5);
            for (_, r) in &frames {
                let r = r.unwrap();
                assert!(r.x.is_finite() && r.y.is_finite(), "{area:?} -> {r:?}");
                assert!(r.w.is_finite() && r.h.is_finite() && r.w >= 0.0 && r.h >= 0.0);
            }
            for d in l.dividers(area) {
                assert!(d.rect.w >= 0.0 && d.rect.h >= 0.0);
            }
            let _ = l.hit_divider(area, nan, inf, nan);
            let _ = l.hit_divider(area, 1.0, 1.0, -4.0);
            for dir in [
                Direction::Left,
                Direction::Right,
                Direction::Up,
                Direction::Down,
            ] {
                let _ = l.neighbor(area, 1, dir);
            }
            let mut c = l.clone();
            let _ = c.drag_divider(area, DividerId(1), nan, 3.0);
            let _ = c.drag_divider(area, DividerId(2), -inf, inf);
            let _ = c.resize_pane(area, 3, Direction::Up, 1e30);
            let _ = c.pane_at(area, nan.into(), 0.0);
        }
    }

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }

        fn coord(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * (self.next() % 10_000) as f32 / 10_000.0
        }
    }

    fn check_invariants(l: &Layout, expected: &HashSet<PaneId>, area: Rect) {
        let panes = l.panes();
        assert_eq!(panes.len(), expected.len());
        assert_eq!(l.len(), expected.len());
        assert_eq!(panes.iter().copied().collect::<HashSet<_>>(), *expected);
        let frames = l.frames(area);
        assert_eq!(frames.iter().map(|(p, _)| *p).collect::<Vec<_>>(), panes);
        match l.zoomed() {
            Some(z) => {
                assert!(expected.len() > 1 && expected.contains(&z));
                for (p, r) in &frames {
                    assert_eq!(r.is_some(), *p == z);
                }
                assert!(l.dividers(area).is_empty());
            }
            None => {
                assert_tiles(l, area);
                assert_eq!(l.dividers(area).len(), expected.len() - 1);
            }
        }
        let order = l.panes();
        let mut unzoomed = l.clone();
        unzoomed.set_zoom(None);
        assert_eq!(
            Layout::from_saved(&unzoomed.to_saved(&order), &order).as_ref(),
            Some(&unzoomed)
        );
    }

    #[test]
    fn random_operation_sequences_keep_invariants() {
        let area = Rect::new(10.0, 20.0, 1400.0, 900.0);
        for seed in 1..=12u64 {
            let mut rng = Lcg(seed * 0x9E37_79B9);
            let mut l = Layout::new(1);
            let mut live: HashSet<PaneId> = HashSet::from([1]);
            let mut next_id = 2;
            for _ in 0..300 {
                let panes = l.panes();
                let pick = panes[rng.below(panes.len())];
                match rng.below(10) {
                    0..=2 if live.len() < 9 => {
                        let dir = if rng.below(2) == 0 {
                            Vertical
                        } else {
                            Horizontal
                        };
                        assert!(l.split(pick, dir, next_id));
                        live.insert(next_id);
                        next_id += 1;
                    }
                    3 | 4 => {
                        let removed = l.remove(pick);
                        assert_eq!(removed, live.len() > 1);
                        if removed {
                            live.remove(&pick);
                        }
                    }
                    5 => {
                        let id = DividerId(rng.below(live.len() + 1));
                        let ok = l.drag_divider(
                            area,
                            id,
                            rng.coord(-200.0, 1700.0),
                            rng.coord(-200.0, 1200.0),
                        );
                        assert_eq!(ok, id.0 < live.len() - 1);
                    }
                    6 => {
                        let other = panes[rng.below(panes.len())];
                        assert!(l.swap(pick, other));
                    }
                    7 => {
                        let dir = [
                            Direction::Left,
                            Direction::Right,
                            Direction::Up,
                            Direction::Down,
                        ][rng.below(4)];
                        l.resize_pane(area, pick, dir, rng.coord(-300.0, 300.0));
                    }
                    8 => match rng.below(4) {
                        0 => l.equalize(),
                        1 => {
                            l.rotate_parent(pick);
                        }
                        2 => {
                            l.toggle_zoom(pick);
                        }
                        _ => {
                            let id = DividerId(rng.below(live.len()));
                            l.set_ratio(id, rng.coord(-0.5, 1.5));
                        }
                    },
                    _ => {
                        let dir = [
                            Direction::Left,
                            Direction::Right,
                            Direction::Up,
                            Direction::Down,
                        ][rng.below(4)];
                        if let Some(n) = l.neighbor(area, pick, dir) {
                            assert!(live.contains(&n) && n != pick);
                        }
                    }
                }
                check_invariants(&l, &live, area);
            }
        }
    }

    #[test]
    fn random_operations_on_small_areas_stay_finite_and_inside() {
        for seed in 1..=6u64 {
            let mut rng = Lcg(seed + 77);
            let area = Rect::new(3.0, 4.0, rng.coord(0.0, 120.0), rng.coord(0.0, 90.0));
            let mut l = Layout::new(1);
            let mut next_id = 2;
            for _ in 0..200 {
                let panes = l.panes();
                let pick = panes[rng.below(panes.len())];
                match rng.below(6) {
                    0 | 1 if panes.len() < 7 => {
                        let dir = if rng.below(2) == 0 {
                            Vertical
                        } else {
                            Horizontal
                        };
                        l.split(pick, dir, next_id);
                        next_id += 1;
                    }
                    2 => {
                        l.remove(pick);
                    }
                    3 => {
                        l.drag_divider(
                            area,
                            DividerId(rng.below(panes.len())),
                            rng.coord(-50.0, 200.0),
                            rng.coord(-50.0, 200.0),
                        );
                    }
                    _ => {
                        l.resize_pane(area, pick, Direction::Right, rng.coord(-100.0, 100.0));
                    }
                }
                if l.zoomed().is_none() {
                    assert_tiles(&l, area);
                }
            }
        }
    }
}

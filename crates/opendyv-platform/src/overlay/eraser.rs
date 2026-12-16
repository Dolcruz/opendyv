//! Object eraser: intersect the swept brush with geometry in encoded video pixels.
use super::{CommandPoint as P, OverlayDrawable as Item, normalized};
use std::collections::VecDeque;

fn segments(points: &[P]) -> impl Iterator<Item = (P, P)> + '_ {
    points.iter().enumerate().map(|(i, &p)| (points[i.saturating_sub(1)], p))
}

fn distance(p: P, a: P, b: P) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx * dx + dy * dy;
    let t = if len == 0. { 0. } else { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len).clamp(0., 1.) };
    (p.x - a.x - t * dx).hypot(p.y - a.y - t * dy)
}

fn overlaps(a: P, b: P, c: P, d: P, r: f64) -> bool {
    let side = |a: P, b: P, p: P| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    (side(a, b, c) * side(a, b, d) < 0. && side(c, d, a) * side(c, d, b) < 0.)
        || distance(a, c, d) <= r
        || distance(b, c, d) <= r
        || distance(c, a, b) <= r
        || distance(d, a, b) <= r
}

pub(super) fn erase(items: &mut VecDeque<Item>, path: &[P], width: f64, frame: (u32, u32)) {
    let (w, h) = (f64::from(frame.0), f64::from(frame.1));
    let pixel = |p: P, unit: bool| if unit { P { x: p.x * w, y: p.y * h } } else { p };
    let project = |pts: &[P]| {
        let unit = pts.iter().all(normalized);
        pts.iter().map(|&p| pixel(p, unit)).collect::<Vec<_>>()
    };
    let brush = project(path);
    let radius = width / 2.;
    let hits = |points: &[P], stroke: f64| {
        segments(&brush).any(|(a, b)| segments(points).any(|(c, d)| overlaps(a, b, c, d, radius + stroke / 2.)))
    };
    items.retain(|item| !match item {
        Item::Polyline { points, width, .. } => hits(&project(points), *width),
        Item::Label { at, .. } => hits(&[pixel(*at, normalized(at))], 0.),
        Item::Circle { center, radius: r, style, .. } => {
            let unit = normalized(center);
            let c = pixel(*center, unit);
            let r = if unit && *r <= 1. { *r * w.min(h) } else { *r };
            let reach = radius + style.width / 2.;
            segments(&brush).any(|(a, b)| {
                distance(c, a, b) <= r + reach
                    && (style.fill.is_some() || distance(c, a, a).max(distance(c, b, b)) >= r - reach)
            })
        }
        Item::Rect { origin, normalized_origin, width, height, style, .. } => {
            let p = pixel(*origin, *normalized_origin);
            let size = pixel(P { x: *width, y: *height }, *normalized_origin && *width <= 1. && *height <= 1.);
            let q = P { x: p.x + size.x, y: p.y + size.y };
            hits(&[p, P { x: q.x, y: p.y }, q, P { x: p.x, y: q.y }, p], style.width)
                || (style.fill.is_some()
                    && brush.iter().any(|a| (p.x..=q.x).contains(&a.x) && (p.y..=q.y).contains(&a.y)))
        }
    });
}

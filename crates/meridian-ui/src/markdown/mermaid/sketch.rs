use crate::theme;
use egui::{Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, vec2};
use egui_mermaid::layout::{Flow, Head, Line, Shape as NodeShape};

pub(super) fn paint(ui: &Ui, flow: &Flow, origin: Pos2, scale: f32) {
    let painter = ui.painter();
    let at = |(x, y)| origin + vec2(x, y) * scale;
    let font = theme::body(super::FONT * scale);
    let ink = theme::text_strong();
    let line = theme::text_muted();
    for group in &flow.groups {
        let (l, t, r, b) = group.rect;
        let rect = Rect::from_min_max(at((l, t)), at((r, b)));
        painter.rect(
            rect,
            theme::RADIUS,
            theme::raised(),
            Stroke::new(1., theme::border_strong()),
            StrokeKind::Inside,
        );
        let title = painter.layout(
            group.title.clone(),
            font.clone(),
            line,
            super::LABEL_WIDTH * scale,
        );
        painter.galley(rect.min + vec2(6., 3.), title, line);
    }
    edges(painter, flow, origin, scale);
    for node in &flow.nodes {
        let center = at((node.x, node.y));
        let rect = Rect::from_center_size(center, vec2(node.w, node.h) * scale);
        if !ui.is_rect_visible(rect) {
            continue;
        }
        outline(painter, rect, node.shape);
        let shift = if node.shape == NodeShape::Cylinder {
            3. * scale
        } else {
            0.
        };
        let mut job = egui::text::LayoutJob::simple(
            node.label.clone(),
            font.clone(),
            ink,
            (super::LABEL_WIDTH + 2.) * scale,
        );
        job.halign = egui::Align::Center;
        let galley = painter.layout_job(job);
        let lines = galley.rows.len();
        let label = Rect::from_center_size(center + vec2(0., shift), galley.size());
        painter.galley(label.center_top(), galley, ink);
        if node.rule > 0 && node.rule < lines {
            let y = label.top() + label.height() * node.rule as f32 / lines as f32;
            painter.hline(rect.x_range().shrink(2.), y, Stroke::new(1., line));
        }
    }
}

fn edges(painter: &Painter, flow: &Flow, origin: Pos2, scale: f32) {
    let at = |(x, y)| origin + vec2(x, y) * scale;
    let line = theme::text_muted();
    for edge in &flow.edges {
        if edge.line == Line::Invisible || edge.points.len() < 2 {
            continue;
        }
        let mut points = edge.points.iter().copied().map(at).collect::<Vec<_>>();
        let stroke = Stroke::new(if edge.line == Line::Thick { 2.4 } else { 1.25 }, line);
        let last = points.len() - 1;
        if edge.head != Head::None {
            points[last] = tip(points[last], points[last - 1]);
            head(painter, points[last], points[last - 1], stroke, edge.head);
        }
        if edge.both {
            points[0] = tip(points[0], points[1]);
            head(painter, points[0], points[1], stroke, Head::Arrow);
        }
        if edge.line == Line::Dotted {
            painter.extend(Shape::dashed_line(&points, stroke, 4., 4.));
        } else {
            painter.line(points, stroke);
        }
    }
    for edge in &flow.edges {
        if !edge.label.is_empty() && edge.line != Line::Invisible {
            let text = painter.layout(
                edge.label.clone(),
                theme::body(super::FONT * scale),
                theme::text_strong(),
                super::LABEL_WIDTH * scale,
            );
            let rect = Rect::from_center_size(at(edge.label_at), text.size());
            painter.rect_filled(rect.expand(2.), 2., theme::surface());
            painter.galley(rect.min, text, theme::text_strong());
        }
    }
}

fn tip(end: Pos2, from: Pos2) -> Pos2 {
    let segment = from - end;
    end + segment.normalized() * (segment.length() * 0.35).min(6.0)
}

fn head(painter: &Painter, tip: Pos2, from: Pos2, stroke: Stroke, kind: Head) {
    let back = (from - tip).normalized() * 7.;
    let side = back.rot90() * 0.52;
    let base = tip + back;
    match kind {
        Head::Arrow => {
            painter.line(vec![base + side, tip, base - side], stroke);
        }
        Head::Circle => {
            painter.circle_filled(tip + back * 0.5, 3.5, stroke.color);
        }
        Head::Cross => {
            painter.line_segment([base + side, tip - side], stroke);
            painter.line_segment([base - side, tip + side], stroke);
        }
        Head::None => {}
    }
}

fn outline(painter: &Painter, rect: Rect, kind: NodeShape) {
    let line = Stroke::new(1.35, theme::text());
    let fill = theme::raised();
    let c = rect.center();
    let inset = vec2(10., 0.);
    let points = match kind {
        NodeShape::Dot => {
            painter.circle_filled(c, rect.width() / 2., line.color);
            return;
        }
        NodeShape::Circle => {
            painter.circle(c, rect.width() / 2., fill, line);
            return;
        }
        NodeShape::Diamond => vec![
            rect.center_top(),
            rect.right_center(),
            rect.center_bottom(),
            rect.left_center(),
        ],
        NodeShape::Hexagon => vec![
            rect.left_top() + inset,
            rect.right_top() - inset,
            rect.right_center(),
            rect.right_bottom() - inset,
            rect.left_bottom() + inset,
            rect.left_center(),
        ],
        NodeShape::Slant => vec![
            rect.left_top() + inset,
            rect.right_top(),
            rect.right_bottom() - inset,
            rect.left_bottom(),
        ],
        NodeShape::Round | NodeShape::Stadium | NodeShape::Cylinder => {
            let r = if kind == NodeShape::Stadium {
                rect.height() / 2.
            } else {
                9.
            };
            painter.rect(rect, r, fill, line, StrokeKind::Inside);
            if kind == NodeShape::Cylinder {
                painter.hline(rect.x_range(), rect.top() + 8., line);
            }
            return;
        }
        NodeShape::Rect => {
            let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
            let x = c.x;
            let y = c.y;
            let p = egui::pos2;
            vec![
                p(l + 5., t),
                p(x, t - 0.7),
                p(r - 5., t + 0.2),
                p(r - 1., t + 1.5),
                p(r, t + 5.),
                p(r + 0.4, y),
                p(r, b - 5.),
                p(r - 1., b - 1.5),
                p(r - 5., b),
                p(x, b + 0.6),
                p(l + 5., b),
                p(l + 1., b - 1.),
                p(l, b - 5.),
                p(l - 0.5, y),
                p(l, t + 5.),
                p(l + 1., t + 1.),
            ]
        }
    };
    painter.add(Shape::convex_polygon(points, fill, line));
}

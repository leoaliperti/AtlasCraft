//! Renders sample junctions and roundabouts, seen from above, to an SVG file.
//!
//! `cargo run -p atlascraft-roads --example junctions -- out.svg`

use std::fmt::Write as _;

use atlascraft_roads::graph::{
    CornerStyle, Network, NodeProperties, RoadError, Roundabout, SegmentKind, Sidewalk, StrokeSpec,
    TrafficSide,
};
use atlascraft_roads::mesh::Material;
use atlascraft_roads::profile::ProfileOptions;
use atlascraft_roads::scene::build;
use atlascraft_roads::stroke::Point;

/// Side of one picture in metres and in pixels.
const TILE: f64 = 130.0;
const PIXELS: f64 = 600.0;

fn pt(x: f64, z: f64) -> Point {
    Point { x, z }
}

fn spec(forward: u8, backward: u8, walk: Sidewalk) -> StrokeSpec {
    let mut s = StrokeSpec::new(SegmentKind::Road { forward, backward });
    s.sidewalk_left = walk;
    s.sidewalk_right = walk;
    s
}

fn star(traffic: TrafficSide, angles: &[f64], lanes: (u8, u8)) -> Result<Network, RoadError> {
    let mut net = Network::new(traffic);
    for &a in angles {
        let (sin, cos) = a.to_radians().sin_cos();
        net.add_stroke(
            &[pt(0.0, 0.0), pt(62.0 * cos, 62.0 * sin)],
            &spec(lanes.0, lanes.1, Sidewalk::Default),
        )?;
    }
    Ok(net)
}

fn roundabout(mut net: Network, radius: f64) -> Result<Network, RoadError> {
    let centre = net
        .nodes()
        .find(|(id, _)| net.arms(*id).len() > 2)
        .map(|(id, _)| id)
        .ok_or(RoadError::UnknownNode)?;
    net.set_roundabout(centre, Some(Roundabout::with_radius(radius)))?;
    Ok(net)
}

fn samples() -> Result<Vec<(&'static str, Network)>, RoadError> {
    let right = TrafficSide::Right;
    let mut mixed = Network::default();
    mixed.add_stroke(
        &[
            pt(-60.0, 10.0),
            pt(-20.0, -5.0),
            pt(20.0, 0.0),
            pt(60.0, 20.0),
        ],
        &spec(2, 1, Sidewalk::Width(2.5)),
    )?;
    mixed.add_stroke(
        &[pt(20.0, 0.0), pt(30.0, -60.0)],
        &spec(1, 0, Sidewalk::Off),
    )?;
    mixed.add_stroke(
        &[pt(-20.0, 60.0), pt(-20.0, -5.0)],
        &StrokeSpec::new(SegmentKind::Path { width: 1.5 }),
    )?;

    let mut square = Network::default();
    square.add_stroke(
        &[pt(-60.0, -30.0), pt(10.0, -30.0), pt(10.0, 60.0)],
        &spec(1, 1, Sidewalk::Default),
    )?;
    let bend = square
        .nodes()
        .find(|(id, _)| square.arms(*id).len() == 2)
        .map(|(id, n)| (id, *n));
    if let Some((id, n)) = bend {
        square.set_node(
            id,
            NodeProperties {
                level: n.level,
                elevation: n.elevation,
                corner: CornerStyle::Square,
                sidewalk_left: n.sidewalk_left,
                sidewalk_right: n.sidewalk_right,
            },
        )?;
    }
    let mut over = spec(1, 1, Sidewalk::Off);
    over.level = 1;
    square.add_stroke(&[pt(-60.0, 40.0), pt(-30.0, 15.0), pt(60.0, 10.0)], &over)?;

    Ok(vec![
        ("cross", star(right, &[0.0, 90.0, 180.0, 270.0], (1, 1))?),
        ("skewed Y", star(right, &[0.0, 30.0, 180.0], (2, 2))?),
        (
            "five arms",
            star(right, &[10.0, 65.0, 140.0, 220.0, 290.0], (1, 1))?,
        ),
        ("mixed", mixed),
        ("square corner and bridge", square),
        (
            "roundabout, right-hand",
            roundabout(star(right, &[0.0, 90.0, 180.0, 270.0], (1, 1))?, 16.0)?,
        ),
        (
            "roundabout, left-hand, 2 lanes",
            roundabout(
                star(TrafficSide::Left, &[0.0, 70.0, 150.0, 215.0, 290.0], (2, 2))?,
                24.0,
            )?,
        ),
        ("roundabout, T with one-way", {
            let mut net = star(right, &[0.0, 180.0], (1, 1))?;
            net.add_stroke(&[pt(0.0, 0.0), pt(0.0, 60.0)], &spec(1, 0, Sidewalk::Off))?;
            roundabout(net, 13.0)?
        }),
    ])
}

fn render() -> Result<String, RoadError> {
    let samples = samples()?;
    let columns = 2;
    let rows = samples.len().div_ceil(columns);
    let (w, h) = (PIXELS * columns as f64, PIXELS * rows as f64);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\">\
         <rect width=\"{w}\" height=\"{h}\" fill=\"#7a9a5a\"/>"
    );
    let flat = |_: f64, _: f64| Some(0.0);
    for (index, (name, net)) in samples.iter().enumerate() {
        let out = build(net, &flat, ProfileOptions::default())?;
        for warning in &out.warnings {
            eprintln!("{name}: {warning:?}");
        }
        let mut triangles: Vec<(f64, Material, [[f64; 3]; 3])> = Vec::new();
        for (&material, mesh) in &out.meshes.0 {
            for t in mesh.indices.as_chunks::<3>().0 {
                let p = [t[0], t[1], t[2]].map(|i| mesh.positions[i as usize]);
                let top = p[0][1].max(p[1][1]).max(p[2][1]);
                triangles.push((top, material, p));
            }
        }
        triangles.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (ox, oy) = (
            (index % columns) as f64 * PIXELS,
            (index / columns) as f64 * PIXELS,
        );
        let scale = PIXELS / TILE;
        // Writing to a String cannot fail.
        let _ = write!(svg, "<g transform=\"translate({ox},{oy})\">");
        for (_, material, p) in triangles {
            let colour = match material {
                Material::Asphalt => "#4a4a4e",
                Material::Footpath => "#b59a6a",
                Material::Marking => "#ffffff",
                Material::Sidewalk => "#c9c6bd",
                Material::Island => "#d9b25c",
                Material::Concrete => "#8f8f96",
                Material::Skirt => "#6c7450",
            };
            let points = p.map(|v| {
                format!(
                    "{:.2},{:.2}",
                    (v[0] + TILE * 0.5) * scale,
                    (v[2] + TILE * 0.5) * scale
                )
            });
            let _ = write!(
                svg,
                "<polygon points=\"{}\" fill=\"{colour}\"/>",
                points.join(" ")
            );
        }
        let _ = write!(
            svg,
            "<text x=\"10\" y=\"24\" font-size=\"18\">{name}</text>\
             <rect width=\"{PIXELS}\" height=\"{PIXELS}\" fill=\"none\" stroke=\"black\"/></g>"
        );
    }
    svg.push_str("</svg>");
    Ok(svg)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: junctions <out.svg>")?;
    std::fs::write(path, render()?)?;
    Ok(())
}

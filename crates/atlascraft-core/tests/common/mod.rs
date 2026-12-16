use atlascraft_core::{Command, Document, Mode, Shape, Stroke};

pub fn brush(mode: Mode, radius: f64, points: &[[f64; 2]]) -> Stroke {
    Stroke {
        mode,
        radius,
        hardness: 0.5,
        shape: Shape::Circle,
        strength: 0.5,
        points: points.to_vec(),
        height: None,
        continues: false,
    }
}

/// Every painted sample with its height, to compare whole maps.
pub fn samples(document: &Document) -> Vec<((i32, i32), usize, f32)> {
    document
        .terrain()
        .chunks()
        .flat_map(|(key, chunk)| {
            (0..128 * 128).filter_map(move |i| chunk.get(i).map(|h| (key, i, h)))
        })
        .collect()
}

pub fn paint(document: &mut Document, stroke: Stroke) -> atlascraft_core::Changes {
    match document.execute(&Command::Stroke(stroke)) {
        Ok(changes) => changes,
        Err(error) => unreachable!("stroke refused: {error}"),
    }
}

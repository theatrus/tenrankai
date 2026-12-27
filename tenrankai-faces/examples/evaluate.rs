//! Counts missed faces on the WIDER FACE validation set, with several settings.
//! Usage: evaluate <wider_face_val_bbx_gt.txt> <images directory> [every nth image]

use std::time::Instant;
use tenrankai_faces::{FaceDetector, Region};

struct Labelled {
    path: String,
    faces: Vec<[f32; 4]>,
    ignored: Vec<[f32; 4]>,
}

fn read_labels(text: &str) -> Vec<Labelled> {
    let mut lines = text.lines();
    let mut images = Vec::new();
    while let Some(path) = lines.next() {
        let count: usize = lines.next().unwrap().trim().parse().unwrap();
        let (mut faces, mut ignored) = (Vec::new(), Vec::new());
        for _ in 0..count.max(1) {
            let values: Vec<f32> = lines
                .next()
                .unwrap()
                .split_whitespace()
                .map(|value| value.parse().unwrap())
                .collect();
            let face = [values[0], values[1], values[2], values[3]];
            if count > 0 && face[2] > 0.0 && face[3] > 0.0 {
                if values[7] == 1.0 {
                    ignored.push(face);
                } else {
                    faces.push(face);
                }
            }
        }
        images.push(Labelled {
            path: path.to_string(),
            faces,
            ignored,
        });
    }
    images
}

fn covered(face: &[f32; 4], regions: &[Region], width: f32, height: f32) -> bool {
    let mut inside = 0;
    for step_y in 0..10 {
        for step_x in 0..10 {
            let x = face[0] + face[2] * (step_x as f32 + 0.5) / 10.0;
            let y = face[1] + face[3] * (step_y as f32 + 0.5) / 10.0;
            inside += usize::from(regions.iter().any(|region| {
                let dx = (x / width - region.x - region.width / 2.0) / (region.width * 0.7);
                let dy = (y / height - region.y - region.height / 2.0) / (region.height * 0.7);
                dx * dx + dy * dy <= 1.0
            }));
        }
    }
    inside >= 70
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let labels = std::fs::read_to_string(&args[1]).unwrap();
    let nth = args.get(3).map_or(10, |value| value.parse().unwrap());
    let images: Vec<Labelled> = read_labels(&labels).into_iter().step_by(nth).collect();
    let bins = [10.0, 20.0, 40.0, 80.0, 160.0, f32::MAX];
    println!(
        "{} images; share of faces covered, by face height in pixels",
        images.len()
    );
    println!("score sides            10-20 20-40 40-80 80-160 160+   extra/image  ms/image");
    for sides in [vec![640], vec![2560, 1280, 640], vec![2560, 1280, 640, 320]] {
        for min_score in [0.5, 0.4, 0.3] {
            let detector = FaceDetector::new()
                .unwrap()
                .with_settings(min_score, sides.clone());
            let (mut found, mut total) = ([0usize; 5], [0usize; 5]);
            let mut extra = 0;
            let mut elapsed = 0.0;
            for labelled in &images {
                let image = image::open(format!("{}/{}", args[2], labelled.path)).unwrap();
                let (width, height) = (image.width() as f32, image.height() as f32);
                let start = Instant::now();
                let regions = detector.detect(&image).unwrap();
                elapsed += start.elapsed().as_secs_f64() * 1e3;
                for face in &labelled.faces {
                    if let Some(bin) = (0..5).find(|&i| face[3] >= bins[i] && face[3] < bins[i + 1])
                    {
                        total[bin] += 1;
                        found[bin] += usize::from(covered(face, &regions, width, height));
                    }
                }
                extra += regions
                    .iter()
                    .filter(|region| {
                        let x = (region.x + region.width / 2.0) * width;
                        let y = (region.y + region.height / 2.0) * height;
                        !labelled.faces.iter().chain(&labelled.ignored).any(|face| {
                            x >= face[0]
                                && y >= face[1]
                                && x <= face[0] + face[2]
                                && y <= face[1] + face[3]
                        })
                    })
                    .count();
            }
            let shares: Vec<String> = found
                .iter()
                .zip(total)
                .map(|(found, total)| {
                    format!("{:5.1}", 100.0 * *found as f32 / total.max(1) as f32)
                })
                .collect();
            println!(
                "{min_score:.1}   {:<16} {}   {:6.2}   {:7.0}",
                format!("{sides:?}"),
                shares.join(" "),
                extra as f32 / images.len() as f32,
                elapsed / images.len() as f64
            );
        }
    }
}

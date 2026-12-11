//! Reading STL and OBJ files, measuring them, and writing the transformed result.

use super::i18n::tr;
use crate::trf;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;

pub type P3 = [f32; 3];

#[derive(Default, Debug, Clone)]
pub struct Mesh {
    pub tris: Vec<[P3; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub size: [f64; 3],
    pub volume_cm3: f64,
    pub triangles: usize,
    /// Edges that do not belong to exactly two triangles.
    pub open_edges: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    /// Percent per axis.
    pub scale: [f64; 3],
    /// Degrees, applied around X, then Y, then Z.
    pub rotate: [f64; 3],
    pub mirror: [bool; 3],
}

impl Default for Transform {
    fn default() -> Self {
        Self { scale: [100.0; 3], rotate: [0.0; 3], mirror: [false; 3] }
    }
}

pub fn load(path: &Path) -> Result<Mesh, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let data = fs::read(path)
        .map_err(|e| trf!("Die Datei {} kann nicht gelesen werden: {}", "The file {} cannot be read: {}", name, e))?;
    let obj = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("obj"));
    let mesh = if obj { parse_obj(&String::from_utf8_lossy(&data)) } else { parse_stl(&data) };
    match mesh {
        Some(m) if !m.tris.is_empty() => Ok(m),
        _ => Err(trf!(
            "Die Datei {} enthält kein lesbares 3D-Modell. Sie ist leer oder beschädigt.",
            "The file {} does not contain a readable 3D model. It is empty or damaged.",
            name
        )),
    }
}

fn parse_stl(d: &[u8]) -> Option<Mesh> {
    // Some binary files start with "solid" too, so the size decides first.
    if d.len() >= 84 {
        let n = u32::from_le_bytes(d[80..84].try_into().ok()?) as usize;
        if n > 0 && d.len() >= n.checked_mul(50)?.checked_add(84)? {
            let f = |o: usize| f32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]);
            let tris = (0..n)
                .map(|i| {
                    let o = 84 + i * 50 + 12;
                    std::array::from_fn(|v| std::array::from_fn(|a| f(o + v * 12 + a * 4)))
                })
                .collect::<Vec<[P3; 3]>>();
            return finite(Mesh { tris });
        }
    }
    let text = std::str::from_utf8(d).ok()?;
    if !text.trim_start().get(..5)?.eq_ignore_ascii_case("solid") {
        return None;
    }
    let mut points = Vec::new();
    for line in text.lines() {
        let mut w = line.split_whitespace();
        if w.next().is_some_and(|k| k.eq_ignore_ascii_case("vertex")) {
            points.push([w.next()?.parse().ok()?, w.next()?.parse().ok()?, w.next()?.parse().ok()?]);
        }
    }
    finite(Mesh { tris: points.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect() })
}

fn parse_obj(text: &str) -> Option<Mesh> {
    let mut pts: Vec<P3> = Vec::new();
    let mut tris = Vec::new();
    for line in text.lines() {
        let mut w = line.split_whitespace();
        match w.next() {
            Some("v") => pts.push([w.next()?.parse().ok()?, w.next()?.parse().ok()?, w.next()?.parse().ok()?]),
            Some("f") => {
                let mut face = Vec::new();
                for r in w {
                    let i: i64 = r.split('/').next()?.parse().ok()?;
                    let i = if i < 0 { pts.len() as i64 + i } else { i - 1 };
                    face.push(*pts.get(usize::try_from(i).ok()?)?);
                }
                for i in 1..face.len().saturating_sub(1) {
                    tris.push([face[0], face[i], face[i + 1]]);
                }
            }
            _ => {}
        }
    }
    finite(Mesh { tris })
}

fn finite(m: Mesh) -> Option<Mesh> {
    m.tris.iter().flatten().flatten().all(|c| c.is_finite()).then_some(m)
}

impl Mesh {
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for p in self.tris.iter().flatten() {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a] as f64);
                hi[a] = hi[a].max(p[a] as f64);
            }
        }
        (lo, hi)
    }

    pub fn info(&self) -> Info {
        let (lo, hi) = self.bounds();
        let mut volume = 0.0;
        let mut edges: HashMap<([u32; 3], [u32; 3]), u32> = HashMap::with_capacity(self.tris.len() * 3 / 2);
        // + 0.0 turns -0.0 into 0.0, which would otherwise count as another point
        let key = |p: &P3| p.map(|c| (c + 0.0).to_bits());
        for t in &self.tris {
            let [a, b, c] = t.map(|p| p.map(f64::from));
            volume += a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
            for (p, q) in [(0, 1), (1, 2), (2, 0)] {
                let (p, q) = (key(&t[p]), key(&t[q]));
                *edges.entry(if p < q { (p, q) } else { (q, p) }).or_default() += 1;
            }
        }
        Info {
            size: std::array::from_fn(|a| hi[a] - lo[a]),
            volume_cm3: (volume / 6000.0).abs(),
            triangles: self.tris.len(),
            open_edges: edges.values().filter(|n| **n != 2).count(),
        }
    }

    /// Scales, mirrors and rotates; the result stands on the plate, centred on the origin.
    pub fn transformed(&self, t: &Transform) -> Mesh {
        let mut m = self.turned(t);
        let (lo, hi) = m.bounds();
        m.shift([-(lo[0] + hi[0]) / 2.0, -(lo[1] + hi[1]) / 2.0, -lo[2]]);
        m
    }

    pub fn shift(&mut self, by: [f64; 3]) {
        for p in self.tris.iter_mut().flatten() {
            for a in 0..3 {
                p[a] = (p[a] as f64 + by[a]) as f32;
            }
        }
    }

    /// Scales, mirrors and rotates around the origin of the file.
    pub fn turned(&self, t: &Transform) -> Mesh {
        let mut m = self.clone();
        let rot = t.rotate.map(|d| d.to_radians().sin_cos());
        let flip = t.mirror.iter().filter(|m| **m).count() % 2 == 1;
        for tri in &mut m.tris {
            for p in tri.iter_mut() {
                let mut v: [f64; 3] = std::array::from_fn(|a| {
                    p[a] as f64 * t.scale[a] / 100.0 * if t.mirror[a] { -1.0 } else { 1.0 }
                });
                for (axis, (sin, cos)) in rot.iter().enumerate() {
                    let (i, j) = ((axis + 1) % 3, (axis + 2) % 3);
                    (v[i], v[j]) = (v[i] * cos - v[j] * sin, v[i] * sin + v[j] * cos);
                }
                *p = v.map(|c| c as f32);
            }
            if flip {
                tri.swap(1, 2); // a mirrored surface would otherwise face inwards
            }
        }
        m
    }

    pub fn write_stl(&self, path: &Path) -> std::io::Result<()> {
        let mut w = BufWriter::new(fs::File::create(path)?);
        w.write_all(&[0; 80])?;
        w.write_all(&(self.tris.len() as u32).to_le_bytes())?;
        for t in &self.tris {
            w.write_all(&[0; 12])?;
            for c in t.iter().flatten() {
                w.write_all(&c.to_le_bytes())?;
            }
            w.write_all(&[0; 2])?;
        }
        w.flush()
    }
}

impl Info {
    /// "20 mal 20 mal 20 mm" - written out because screen readers skip the × sign.
    pub fn size_text(&self) -> String {
        let [x, y, z] = self.size.map(|s| super::i18n::num(s, 1));
        trf!("{} mal {} mal {} mm", "{} by {} by {} mm", x, y, z)
    }

    pub fn describe(&self) -> String {
        let [x, y, z] = self.size.map(|s| super::i18n::num(s, 2));
        let mut s = trf!(
            "Breite {} mm, Tiefe {} mm, Höhe {} mm. Volumen {} Kubikzentimeter, {} Dreiecke.",
            "Width {} mm, depth {} mm, height {} mm. Volume {} cubic centimetres, {} triangles.",
            x,
            y,
            z,
            super::i18n::num(self.volume_cm3, 2),
            self.triangles
        );
        if self.open_edges > 0 {
            s.push(' ');
            s.push_str(tr(
                "Achtung: Die Oberfläche ist nicht ganz geschlossen. Bambu Studio versucht das beim Slicen zu reparieren.",
                "Warning: the surface is not fully closed. Bambu Studio tries to repair this while slicing.",
            ));
        }
        s
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A box with the corner at the origin.
    pub fn cuboid(x: f32, y: f32, z: f32) -> Mesh {
        let v = [[0., 0., 0.], [x, 0., 0.], [x, y, 0.], [0., y, 0.], [0., 0., z], [x, 0., z], [x, y, z], [0., y, z]];
        let f = [
            [0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4],
            [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7],
        ];
        Mesh { tris: f.iter().map(|t| t.map(|i: usize| v[i])).collect() }
    }

    fn close(a: [f64; 3], b: [f64; 3]) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3), "{a:?} != {b:?}");
    }

    #[test]
    fn measures_a_box() {
        let i = cuboid(10., 20., 30.).info();
        close(i.size, [10., 20., 30.]);
        assert!((i.volume_cm3 - 6.0).abs() < 1e-6);
        assert_eq!((i.triangles, i.open_edges), (12, 0));
        let mut open = cuboid(10., 20., 30.);
        open.tris.pop();
        assert_eq!(open.info().open_edges, 3);
    }

    #[test]
    fn transforms_and_stands_on_the_plate() {
        let m = cuboid(10., 20., 30.);
        let t = Transform { scale: [200., 100., 50.], rotate: [90., 0., 0.], mirror: [true, false, false] };
        let r = m.transformed(&t);
        close(r.info().size, [20., 15., 20.]);
        let (lo, hi) = r.bounds();
        close(lo, [-10., -7.5, 0.]);
        close(hi, [10., 7.5, 20.]);
        // still facing outwards: the signed volume stays positive
        let signed: f64 = r.tris.iter().map(|t| {
            let [a, b, c] = t.map(|p| p.map(f64::from));
            a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0])
        }).sum();
        assert!(signed > 0.0);
    }

    #[test]
    fn rejects_broken_files() {
        for bad in [&b""[..], b"hello", b"solid x\nvertex 1 2\n", &[0; 84], &[0xff; 200]] {
            assert!(parse_stl(bad).is_none_or(|m| m.tris.is_empty()), "{bad:?}");
        }
        assert!(parse_obj("v 0 0 0\nf 1 2 3\n").is_none());
    }

    #[test]
    fn reads_what_it_writes() {
        let p = std::env::temp_dir().join(format!("bambu-access-mesh-{}.stl", std::process::id()));
        cuboid(1., 2., 3.).write_stl(&p).unwrap();
        let m = load(&p).unwrap();
        fs::remove_file(&p).unwrap();
        close(m.info().size, [1., 2., 3.]);
        let obj = parse_obj("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1/1 2/2 3/3 4/4\nf -4 -3 -2\n").unwrap();
        assert_eq!(obj.tris.len(), 3);
    }
}

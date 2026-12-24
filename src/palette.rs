//! Picking the colours a picture is reduced to.
//!
//! Distances are taken in Oklab, where equal steps look equal: a dark blue and
//! a black are two colours there, and two shades of sky are nearly one.

use std::collections::HashMap;

use crate::edges::Pixel;
use crate::image::{Image, Rgba};

/// A colour as the eye weighs it: `[lightness, green-red, blue-yellow]`.
pub type Seen = [f32; 3];

pub fn seen(c: Rgba) -> Seen {
    static LINEAR: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    let table = LINEAR.get_or_init(|| {
        std::array::from_fn(|i| {
            let c = i as f64 / 255.0;
            (if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }) as f32
        })
    });
    let (r, g, b) = (table[c.r as usize], table[c.g as usize], table[c.b as usize]);
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        // The colour axes are short compared to the lightness.
        1.5 * (1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s),
        1.5 * (0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s),
    ]
}

pub fn far2(a: &Seen, b: &Seen) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

/// The closest palette entry and its squared distance.
pub fn closest(c: &Seen, palette: &[Seen]) -> (usize, f32) {
    let mut best = (0, f32::MAX);
    for (i, p) in palette.iter().enumerate() {
        let d = far2(c, p);
        if d < best.1 {
            best = (i, d);
        }
    }
    best
}

/// The keys are colours, three bytes: a full hash would cost more than the
/// rest of the work on a pixel.
#[derive(Default, Clone)]
pub struct Quick(u64);
impl std::hash::Hasher for Quick {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u32(b as u32);
        }
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0 ^ v as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
    }
}
pub type ByColour<T> = HashMap<u32, T, std::hash::BuildHasherDefault<Quick>>;

/// One colour of the picture, or a small group of nearly equal ones.
pub struct Entry {
    pub colour: Rgba,
    pub seen: Seen,
    /// Pixels that have it.
    pub count: u64,
    /// How many of those lie inside an even area.
    pub flat: u64,
}

/// The colours of a picture with their frequency, most frequent first.
///
/// Soft edge pixels do not count. A picture that consists of little else is
/// taken as it is.
pub fn colours(img: &Image, kinds: &[Pixel], key: impl Fn(&Rgba) -> u32 + Sync) -> Vec<Entry> {
    let own = kinds.iter().filter(|k| k.has_colour()).count();
    let visible = kinds.iter().filter(|k| **k != Pixel::Clear).count();
    let all = own * 20 < visible;
    let parts = crate::parallel::spans(img.height, img.width, |rows| {
        let mut found: ByColour<[u64; 5]> = ByColour::default();
        let part = rows.start * img.width..rows.end * img.width;
        for (p, kind) in img.pixels[part.clone()].iter().zip(&kinds[part]) {
            if kind.has_colour() || (all && *kind != Pixel::Clear) {
                let e = found.entry(key(p)).or_insert([0; 5]);
                e[0] += 1;
                e[1] += p.r as u64;
                e[2] += p.g as u64;
                e[3] += p.b as u64;
                e[4] += (*kind == Pixel::Flat) as u64;
            }
        }
        found
    });
    let mut parts = parts.into_iter();
    let mut found = parts.next().unwrap_or_default();
    for part in parts {
        for (k, v) in part {
            found.entry(k).or_insert([0; 5]).iter_mut().zip(v).for_each(|(e, v)| *e += v);
        }
    }
    let mut out: Vec<Entry> = found
        .into_values()
        .map(|[n, r, g, b, flat]| {
            let mean = |sum: u64| ((sum + n / 2) / n) as u8;
            let colour = Rgba::new(mean(r), mean(g), mean(b), 255);
            Entry { colour, seen: seen(colour), count: n, flat }
        })
        .collect();
    // The order of a hash map is not one to build on: ties are broken by the
    // colour, so the same picture always gives the same palette.
    out.sort_by_key(|e| (std::cmp::Reverse(e.count), e.colour.r, e.colour.g, e.colour.b));
    out
}

struct Group {
    members: Vec<u32>,
    /// What the best cut saves, and where it is: channel and position in the
    /// order along that channel.
    gain: f64,
    channel: usize,
    cut: usize,
}

impl Group {
    /// Find the cut that leaves the least error behind.
    fn new(members: Vec<u32>, entries: &[Entry]) -> Group {
        let mut g = Group { members, gain: 0.0, channel: 0, cut: 0 };
        if g.members.len() < 2 {
            return g;
        }
        let weigh = |m: &[u32], c: usize| {
            m.iter().fold((0.0f64, 0.0f64, 0.0f64), |(n, s, q), &i| {
                let e = &entries[i as usize];
                let (w, v) = (e.count as f64, e.seen[c] as f64);
                (n + w, s + w * v, q + w * v * v)
            })
        };
        let spread: [f64; 3] = std::array::from_fn(|c| {
            let (n, s, q) = weigh(&g.members, c);
            q - s * s / n
        });
        g.channel = (0..3).max_by(|&a, &b| spread[a].total_cmp(&spread[b])).unwrap_or(0);
        let c = g.channel;
        g.sort(entries);
        let (n, s, _) = weigh(&g.members, c);
        let (mut ln, mut ls) = (0.0, 0.0);
        for (k, &i) in g.members.iter().enumerate().take(g.members.len() - 1) {
            let e = &entries[i as usize];
            ln += e.count as f64;
            ls += e.count as f64 * e.seen[c] as f64;
            let gain = ls * ls / ln + (s - ls).powi(2) / (n - ln) - s * s / n;
            if gain > g.gain {
                g.gain = gain;
                g.cut = k + 1;
            }
        }
        g
    }

    fn sort(&mut self, entries: &[Entry]) {
        let c = self.channel;
        self.members.sort_by(|&a, &b| {
            entries[a as usize].seen[c].total_cmp(&entries[b as usize].seen[c]).then(a.cmp(&b))
        });
    }
}

/// At most `target` colours that stand for all entries: cut the group with the
/// largest error in two until there are enough, then let the groups settle.
pub fn choose(entries: &[Entry], target: usize, rounds: u32) -> Vec<Rgba> {
    if entries.len() <= target {
        return entries.iter().map(|e| e.colour).collect();
    }
    let mut groups = vec![Group::new((0..entries.len() as u32).collect(), entries)];
    while groups.len() < target.max(1) {
        let Some(at) = (0..groups.len())
            .filter(|&i| groups[i].cut > 0)
            .max_by(|&a, &b| groups[a].gain.total_cmp(&groups[b].gain).then(b.cmp(&a)))
        else {
            break;
        };
        let mut group = groups.swap_remove(at);
        let right = group.members.split_off(group.cut);
        groups.push(Group::new(group.members, entries));
        groups.push(Group::new(right, entries));
    }
    let mut members: Vec<Vec<u32>> = groups.into_iter().map(|g| g.members).collect();
    let mut centres: Vec<Seen> = members.iter().map(|m| centre(m, entries)).collect();
    for _ in 0..rounds {
        let near = nearest(entries, &centres);
        for m in &mut members {
            m.clear();
        }
        for (i, n) in near.into_iter().enumerate() {
            members[n as usize].push(i as u32);
        }
        let mut moved = 0.0f32;
        for (m, c) in members.iter().zip(&mut centres) {
            if !m.is_empty() {
                let to = centre(m, entries);
                moved = moved.max(far2(&to, c));
                *c = to;
            }
        }
        if moved < 1e-7 {
            break;
        }
    }
    let mut out: Vec<Rgba> = Vec::with_capacity(members.len());
    for m in members.iter().filter(|m| !m.is_empty()) {
        let c = colour_of(m, entries);
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn nearest(entries: &[Entry], centres: &[Seen]) -> Vec<u32> {
    let mut out = vec![0u32; entries.len()];
    let band = entries.len().div_ceil(crate::parallel::threads()).max(2048);
    std::thread::scope(|scope| {
        for (to, from) in out.chunks_mut(band).zip(entries.chunks(band)) {
            scope.spawn(move || {
                for (t, e) in to.iter_mut().zip(from) {
                    *t = closest(&e.seen, centres).0 as u32;
                }
            });
        }
    });
    out
}

fn centre(members: &[u32], entries: &[Entry]) -> Seen {
    let mut sum = [0.0f64; 4];
    for &i in members {
        let e = &entries[i as usize];
        let w = e.count as f64;
        for k in 0..3 {
            sum[k] += e.seen[k] as f64 * w;
        }
        sum[3] += w;
    }
    [0, 1, 2].map(|k| (sum[k] / sum[3].max(1.0)) as f32)
}

/// The colour a group is drawn in. Where one exact colour stands out, that is
/// the one that was drawn and the others are noise around it; a logo keeps its
/// brand colour to the last digit. Otherwise it is the mean.
fn colour_of(members: &[u32], entries: &[Entry]) -> Rgba {
    let total: u64 = members.iter().map(|&i| entries[i as usize].count).sum();
    if let Some(top) = members.iter().map(|&i| &entries[i as usize]).max_by_key(|e| e.count) {
        if top.count * 5 >= total * 2 {
            return top.colour;
        }
    }
    let mean = |of: fn(Rgba) -> u8| {
        let sum: u64 = members
            .iter()
            .map(|&i| of(entries[i as usize].colour) as u64 * entries[i as usize].count)
            .sum();
        ((sum + total / 2) / total.max(1)) as u8
    };
    Rgba::new(mean(|c| c.r), mean(|c| c.g), mean(|c| c.b), 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(r: u8, g: u8, b: u8, count: u64) -> Entry {
        let colour = Rgba::new(r, g, b, 255);
        Entry { colour, seen: seen(colour), count, flat: count }
    }

    #[test]
    fn white_is_one_and_grey_has_no_hue() {
        let w = seen(Rgba::new(255, 255, 255, 255));
        assert!((w[0] - 1.0).abs() < 1e-3 && w[1].abs() < 1e-3 && w[2].abs() < 1e-3, "{w:?}");
    }

    #[test]
    fn navy_and_black_are_two_colours() {
        // Measured by brightness alone they were nearly the same.
        let far = |a, b| far2(&seen(a), &seen(b)).sqrt();
        let black = Rgba::new(0, 0, 0, 255);
        let near_black = Rgba::new(20, 20, 24, 255);
        let navy = Rgba::new(16, 42, 120, 255);
        assert!(far(navy, near_black) > 1.5 * far(black, near_black) * 0.5);
        assert!(far(navy, near_black) > 0.15, "{}", far(navy, near_black));
    }

    #[test]
    fn a_rare_colour_gets_its_own_place() {
        let mut all = vec![entry(220, 20, 30, 200)];
        for i in 0..60 {
            all.push(entry(250 - i / 10, 250, 250 - i / 12, 3000));
            all.push(entry(20 + i / 10, 30, 90, 2000));
        }
        let pal = choose(&all, 3, 8);
        assert!(pal.contains(&Rgba::new(220, 20, 30, 255)), "{pal:?}");
    }

    #[test]
    fn the_drawn_colour_wins_over_the_noise_around_it() {
        let all = [entry(200, 24, 40, 900), entry(202, 25, 41, 100), entry(190, 30, 44, 90), entry(0, 0, 0, 500)];
        let pal = choose(&all, 2, 8);
        assert!(pal.contains(&Rgba::new(200, 24, 40, 255)), "{pal:?}");
    }
}

//! Pure interaction rules shared by the hook and the UI; coordinates are logical pixels.
use std::f64::consts::{FRAC_PI_2, PI, TAU};
pub mod model;

pub const RADIUS: f64 = 112.0;
pub const ICON_RADIUS: f64 = 29.0;
pub const FOLDER_BUTTON_RADIUS: f64 = 18.0;
pub const SIZE: f64 = 360.0;

pub fn icon_center(slot: usize) -> (f64, f64) {
    let angle = slot as f64 * TAU / 8.0 - FRAC_PI_2;
    (RADIUS * angle.cos(), RADIUS * angle.sin())
}

pub fn icon_at(x: f64, y: f64) -> Option<usize> {
    (0..8).find(|&slot| {
        let (cx, cy) = icon_center(slot);
        (x - cx).hypot(y - cy) <= ICON_RADIUS
    })
}

pub fn folder_centers(
    (x, y): (f64, f64),
    count: usize,
    bounds: Option<[f64; 4]>,
) -> Vec<(f64, f64)> {
    let heading = y.atan2(x);
    let arc = |offset: f64, spacing: f64| {
        (0..count).map(move |i| {
            let angle = heading + offset + (i as f64 - (count - 1) as f64 / 2.0) * spacing;
            (200.0 * angle.cos(), 200.0 * angle.sin())
        })
    };
    let mut best = (0.0, 0.21);
    if let Some([left, top, right, bottom]) = bounds {
        let mut best_overflow = f64::INFINITY;
        // Keep the wider spacing unless the arc needs to fit in a tight corner.
        let offsets = (0..=36).flat_map(|step| [step as f64, -(step as f64)]);
        for (spacing, offset) in [0.21, 0.185]
            .into_iter()
            .flat_map(|spacing| offsets.clone().map(move |step| (spacing, step * PI / 36.0)))
        {
            let overflow: f64 = arc(offset, spacing)
                .map(|(x, y)| {
                    (left + FOLDER_BUTTON_RADIUS - x).max(0.0)
                        + (top + FOLDER_BUTTON_RADIUS - y).max(0.0)
                        + (x + FOLDER_BUTTON_RADIUS - right).max(0.0)
                        + (y + FOLDER_BUTTON_RADIUS - bottom).max(0.0)
                })
                .sum();
            if overflow < best_overflow {
                best_overflow = overflow;
                best = (offset, spacing);
            }
            if overflow == 0.0 {
                break;
            }
        }
    }
    arc(best.0, best.1).collect()
}

pub fn direction(x: f64, y: f64, min_distance: f64) -> Option<usize> {
    if x.hypot(y) < min_distance {
        return None;
    }
    Some((((y.atan2(x) + FRAC_PI_2 + PI / 8.0).rem_euclid(TAU)) / (TAU / 8.0)) as usize % 8)
}

#[derive(Default)]
pub struct Gesture {
    wheel_adjusted: bool,
    remainder: i32,
}

impl Gesture {
    pub fn reset_remainder(&mut self) {
        self.remainder = 0;
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Windows reports 120 units per notch. Preserve high-resolution wheel remainders.
    pub fn wheel(&mut self, delta: i16, over_volume: bool) -> i32 {
        if !over_volume {
            self.remainder = 0;
            return 0;
        }
        self.wheel_adjusted = true;
        self.remainder += i32::from(delta);
        let notches = self.remainder / 120;
        self.remainder %= 120;
        notches
    }

    pub fn release(&self, selected: Option<usize>) -> Option<usize> {
        if self.wheel_adjusted { None } else { selected }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_follow_each_button_and_turn_inward_at_the_monitor_edge() {
        assert!(folder_centers(icon_center(0), 0, None).is_empty());
        for index in 0..8 {
            let anchor = icon_center(index);
            let centers = folder_centers(anchor, 8, None);
            let (x, y) = folder_centers(anchor, 1, None)[0];
            assert!((x - anchor.0 * 200.0 / RADIUS).abs() < 0.001);
            assert!((y - anchor.1 * 200.0 / RADIUS).abs() < 0.001);
            assert!(centers.windows(2).all(|pair| {
                (pair[0].0 - pair[1].0).hypot(pair[0].1 - pair[1].1)
                    >= 2.0 * FOLDER_BUTTON_RADIUS + 5.0
            }));
        }
        let centers = folder_centers(icon_center(2), 4, Some([-800.0, -300.0, 15.0, 300.0]));
        assert!(
            centers
                .iter()
                .all(|&(x, _)| x + FOLDER_BUTTON_RADIUS <= 15.0)
        );
        let centers = folder_centers(icon_center(7), 8, Some([0.0, 0.0, 800.0, 600.0]));
        assert!(
            centers
                .iter()
                .all(|&(x, y)| x >= FOLDER_BUTTON_RADIUS && y >= FOLDER_BUTTON_RADIUS)
        );
    }

    #[test]
    fn eight_directions_and_actual_icon_hit_regions() {
        for slot in 0..8 {
            let (x, y) = icon_center(slot);
            assert_eq!(direction(x, y, 48.0), Some(slot));
            assert_eq!(icon_at(x, y), Some(slot));
        }
        assert_eq!(direction(0.0, 0.0, 48.0), None);
        assert_eq!(icon_at(0.0, 0.0), None);
        assert_eq!(icon_at(0.0, -170.0), None);
    }

    #[test]
    fn wheel_aggregates_and_consumes_release_even_below_a_notch() {
        let mut gesture = Gesture::default();
        assert_eq!(gesture.wheel(30, true), 0);
        assert_eq!(gesture.release(Some(0)), None);
        assert_eq!(gesture.wheel(90, true), 1);
        assert_eq!(gesture.wheel(-240, true), -2);
        gesture.reset();
        assert_eq!(gesture.release(Some(2)), Some(2));
        assert_eq!(gesture.wheel(120, false), 0);
        assert_eq!(gesture.release(Some(2)), Some(2));
    }

    #[test]
    fn wheel_remainder_does_not_leak_between_hover_regions() {
        let mut gesture = Gesture::default();
        assert_eq!(gesture.wheel(60, true), 0);
        gesture.wheel(120, false);
        assert_eq!(gesture.wheel(60, true), 0);
    }
}

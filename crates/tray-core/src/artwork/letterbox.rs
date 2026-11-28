//! Trimming the bars some Artwork has baked into the image: a portrait video
//! in a 16:9 video thumbnail (YouTube Shorts) or a letterboxed film. Without
//! the trim the Device would draw the bars, and they would darken the
//! Backdrop and pull the Accent toward gray.
//!
//! Sizes here are at most `MAX_SOURCE_SIDE` (4096) pixels a side, which the
//! image reader enforces, so the arithmetic on them cannot overflow a `u32`
//! and the narrowing `as` casts below cannot truncate.

use image::RgbImage;
use std::ops::Range;

/// Only an image whose sides differ by more than this share (in percent) of
/// the longer one is trimmed: covers are square, bars come from 16:9 and 4:3
/// video thumbnails.
const MIN_ASPECT_DIFFERENCE_PERCENT: u32 = 10;

/// A bar is at least this share (in percent) of the side it is on, so a
/// frame or a thin border of a cover stays.
const MIN_BAR_PERCENT: u32 = 4;

/// The two bars of a side differ in width by at most this share (in percent)
/// of the side: bars baked in by a player are the same on both sides.
const SYMMETRY_PERCENT: u32 = 2;

/// What is left of a side is at least this share (in percent) of it, so a
/// cover that is mostly one color is not cut down to a sliver.
const MIN_PICTURE_PERCENT: u32 = 30;

/// How far (per channel, 0 to 255) a pixel of a bar may be from the bar's
/// color, which also tells how far the colors of the two bars of a side may
/// differ: room for the noise of lossy compression, not for a gradient.
const COLOR_TOLERANCE: u8 = 12;

/// `image` without the bars at its edges, or as it is when it has none. A bar
/// is a run of rows or columns of one color from the edge inwards. Only clear
/// bars go, and only from an image that is not (nearly) square: the same
/// color on both ends of a side, about as wide on both, each at least
/// [`MIN_BAR_PERCENT`] of the side, and at least [`MIN_PICTURE_PERCENT`] of
/// the side left. Columns and rows are judged on their own.
pub(super) fn trim_bars(image: RgbImage) -> RgbImage {
    let (columns, rows) = picture_of(&image);
    if columns.len() as u32 == image.width() && rows.len() as u32 == image.height() {
        return image;
    }
    image::imageops::crop_imm(
        &image,
        columns.start,
        rows.start,
        columns.end - columns.start,
        rows.end - rows.start,
    )
    .to_image()
}

/// The columns and the rows of `image` that are no bar.
fn picture_of(image: &RgbImage) -> (Range<u32>, Range<u32>) {
    let (width, height) = image.dimensions();
    let whole = (0..width, 0..height);
    if width.abs_diff(height) * 100 <= width.max(height) * MIN_ASPECT_DIFFERENCE_PERCENT {
        return whole;
    }
    let columns = picture(width, |column| {
        uniform_color((0..height).map(|row| image.get_pixel(column, row).0))
    });
    let rows = picture(height, |row| {
        uniform_color((0..width).map(|column| image.get_pixel(column, row).0))
    });
    (columns, rows)
}

/// A run of lines of one color from an edge inwards.
struct Bar {
    width: u32,
    color: [u8; 3],
}

/// The part of a side of `length` lines that is no bar. `color(line)` is the
/// color of a line if it has only one.
fn picture(length: u32, color: impl Fn(u32) -> Option<[u8; 3]>) -> Range<u32> {
    let whole = 0..length;
    let share = |percent: u32| (length * percent / 100).max(1);
    // A bar that leaves less than the picture needs (even next to the least
    // bar the other end must have) is no clear bar: its width is not needed.
    let longest = length - share(MIN_PICTURE_PERCENT);
    let Some(start) = bar((0..length).map(&color), longest) else {
        return whole;
    };
    if start.width < share(MIN_BAR_PERCENT) {
        return whole;
    }
    let Some(end) = bar((0..length).rev().map(&color), longest) else {
        return whole;
    };
    let left = length.checked_sub(start.width + end.width);
    let clear = near(start.color, end.color)
        && end.width >= share(MIN_BAR_PERCENT)
        && start.width.abs_diff(end.width) <= share(SYMMETRY_PERCENT)
        && left.is_some_and(|left| left >= share(MIN_PICTURE_PERCENT));
    if clear {
        start.width..length - end.width
    } else {
        whole
    }
}

/// The bar the lines, from an edge inwards, start with: the first line's
/// color and as many lines as have it within [`COLOR_TOLERANCE`], looking at
/// `limit` lines at most.
fn bar(colors: impl Iterator<Item = Option<[u8; 3]>>, limit: u32) -> Option<Bar> {
    let mut colors = colors.take(limit as usize);
    let color = colors.next()??;
    let more = colors
        .take_while(|&other| other.is_some_and(|other| near(color, other)))
        .count();
    Some(Bar {
        width: 1 + more as u32,
        color,
    })
}

/// The color of a line of `pixels` (at least one) if all of it is that color
/// within [`COLOR_TOLERANCE`]: their mean.
fn uniform_color(pixels: impl Iterator<Item = [u8; 3]> + Clone) -> Option<[u8; 3]> {
    let (count, sums) = pixels
        .clone()
        .fold((0_u32, [0_u32; 3]), |(count, sums), pixel| {
            (count + 1, [0, 1, 2].map(|c| sums[c] + u32::from(pixel[c])))
        });
    // A mean of values up to 255 is up to 255.
    let mean = sums.map(|sum| (sum / count) as u8);
    pixels
        .into_iter()
        .all(|pixel| near(pixel, mean))
        .then_some(mean)
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter()
        .zip(b)
        .all(|(&a, b)| a.abs_diff(b) <= COLOR_TOLERANCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: [u8; 3] = [0, 0, 0];
    const WHITE: [u8; 3] = [255, 255, 255];

    /// Pseudo-random noise of up to `amount` above `color`, the same for the
    /// same place.
    fn noisy(color: [u8; 3], amount: u8) -> impl Fn(u32, u32) -> [u8; 3] {
        move |x, y| {
            let n = x
                .wrapping_mul(2_654_435_761)
                .wrapping_add(y.wrapping_mul(40_503));
            let [a, b, c, _] = n.to_le_bytes();
            let mut color = color;
            for (channel, noise) in color.iter_mut().zip([a, b, c]) {
                *channel += noise % (amount + 1);
            }
            color
        }
    }

    /// An image of `size` whose box at `at` of `picture` size shows a
    /// gradient nowhere near black or white, without a uniform edge; around
    /// it `bars` is drawn.
    fn framed(
        size: (u32, u32),
        at: (u32, u32),
        picture: (u32, u32),
        bars: impl Fn(u32, u32) -> [u8; 3],
    ) -> RgbImage {
        RgbImage::from_fn(size.0, size.1, |x, y| {
            let inside =
                (at.0..at.0 + picture.0).contains(&x) && (at.1..at.1 + picture.1).contains(&y);
            image::Rgb(if inside {
                let (x, y) = (x - at.0, y - at.1);
                [
                    (60 + 150 * x / picture.0.max(2).saturating_sub(1)) as u8,
                    (80 + 100 * y / picture.1.max(2).saturating_sub(1)) as u8,
                    120,
                ]
            } else {
                bars(x, y)
            })
        })
    }

    fn black_bars(size: (u32, u32), at: (u32, u32), picture: (u32, u32)) -> RgbImage {
        framed(size, at, picture, |_, _| BLACK)
    }

    /// Asserts that exactly `columns` and `rows` are kept, and that
    /// [`trim_bars`] cuts the image to them.
    #[track_caller]
    fn assert_trimmed(image: RgbImage, columns: Range<u32>, rows: Range<u32>) {
        assert_eq!(picture_of(&image), (columns.clone(), rows.clone()));
        let trimmed = trim_bars(image);
        assert_eq!(
            trimmed.dimensions(),
            (columns.end - columns.start, rows.end - rows.start)
        );
    }

    /// Asserts that `image` is used as it is.
    #[track_caller]
    fn assert_untouched(image: RgbImage) {
        let (width, height) = image.dimensions();
        assert_eq!(picture_of(&image), (0..width, 0..height));
        assert_eq!(trim_bars(image.clone()), image);
    }

    #[test]
    fn bars_left_and_right_of_a_portrait_picture_are_cut() {
        assert_trimmed(
            black_bars((1280, 720), (438, 0), (404, 720)),
            438..842,
            0..720,
        );
    }

    #[test]
    fn bars_above_and_below_a_wide_picture_are_cut() {
        assert_trimmed(black_bars((800, 600), (0, 75), (800, 450)), 0..800, 75..525);
    }

    #[test]
    fn bars_on_all_four_sides_are_cut_together() {
        // 6.25 % of the width and of the height.
        assert_trimmed(
            black_bars((1280, 720), (80, 45), (1120, 630)),
            80..1200,
            45..675,
        );
    }

    #[test]
    fn bars_of_any_solid_color_are_cut() {
        for color in [WHITE, [20, 40, 200], [128, 128, 128]] {
            let image = framed((1280, 720), (438, 0), (404, 720), |_, _| color);

            assert_trimmed(image, 438..842, 0..720);
        }
    }

    #[test]
    fn noise_in_the_bars_within_the_tolerance_is_no_obstacle() {
        for color in [BLACK, [247, 247, 247]] {
            let image = framed((1280, 720), (438, 0), (404, 720), noisy(color, 8));

            assert_trimmed(image, 438..842, 0..720);
        }
    }

    #[test]
    fn noise_beyond_the_tolerance_is_no_bar() {
        // A dark photo: noise far above the tolerance around a light picture.
        let image = framed((600, 400), (200, 50), (200, 300), noisy(BLACK, 48));

        assert_untouched(image);
    }

    #[test]
    fn bars_of_slightly_different_widths_are_cut_at_their_own_widths() {
        // 2 % of 1280 is 25.6 pixels.
        assert_trimmed(
            black_bars((1280, 720), (400, 0), (460, 720)),
            400..860,
            0..720,
        );
        assert_untouched(black_bars((1280, 720), (400, 0), (450, 720)));
    }

    #[test]
    fn bars_of_very_different_widths_are_no_clear_bars() {
        assert_untouched(black_bars((1280, 720), (100, 0), (880, 720)));
    }

    #[test]
    fn a_bar_on_one_side_only_is_no_clear_bar() {
        assert_untouched(black_bars((1280, 720), (438, 0), (842, 720)));
    }

    #[test]
    fn bars_of_different_colors_are_no_clear_bars() {
        let image = framed((1280, 720), (438, 0), (404, 720), |x, _| {
            if x < 438 { BLACK } else { WHITE }
        });

        assert_untouched(image);
    }

    #[test]
    fn bars_must_be_at_least_4_percent_of_the_side() {
        // 4 % of 1280 is 51.2 pixels.
        assert_trimmed(
            black_bars((1280, 720), (51, 0), (1178, 720)),
            51..1229,
            0..720,
        );
        assert_untouched(black_bars((1280, 720), (50, 0), (1180, 720)));
    }

    #[test]
    fn at_least_30_percent_of_the_side_must_be_left() {
        assert_trimmed(
            black_bars((1000, 500), (350, 0), (300, 500)),
            350..650,
            0..500,
        );
        assert_untouched(black_bars((1000, 500), (355, 0), (290, 500)));
    }

    #[test]
    fn a_solid_image_is_no_picture() {
        assert_untouched(RgbImage::from_pixel(1280, 720, image::Rgb(BLACK)));
    }

    #[test]
    fn a_square_cover_is_never_trimmed() {
        // A black cover with a light center of half the side, and one with a
        // logo of a third of it.
        assert_untouched(black_bars((300, 300), (75, 75), (150, 150)));
        assert_untouched(black_bars((300, 300), (100, 100), (100, 100)));
    }

    #[test]
    fn an_image_is_trimmed_only_when_its_sides_differ_by_more_than_10_percent() {
        // The same bars around a picture a third of the width.
        assert_untouched(black_bars((1100, 1000), (350, 0), (400, 1000)));
        assert_trimmed(
            black_bars((1200, 1000), (400, 0), (400, 1000)),
            400..800,
            0..1000,
        );
    }
}

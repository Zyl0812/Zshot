//! Arranges recognised pieces of text the way a person would read them.

/// A piece of text and where it is.
#[derive(Clone, Debug)]
pub struct Block {
    pub text: String,
    pub center_x: f32,
    pub center_y: f32,
    pub height: f32,
}

/// Joins blocks on the same line with spaces and lines with line breaks.
pub fn to_plain_text(mut blocks: Vec<Block>) -> String {
    if blocks.is_empty() {
        return String::new();
    }
    let mut heights: Vec<f32> = blocks
        .iter()
        .map(|b| b.height)
        .filter(|h| *h > 0.0)
        .collect();
    heights.sort_by(f32::total_cmp);
    let median = heights.get(heights.len() / 2).copied().unwrap_or(16.0);
    // The minimum keeps tiny text from falling apart into one line per word.
    let tolerance = (median * 0.6).max(8.0);

    blocks.sort_by(|a, b| {
        a.center_y
            .total_cmp(&b.center_y)
            .then(a.center_x.total_cmp(&b.center_x))
    });
    let mut lines: Vec<Vec<Block>> = Vec::new();
    for block in blocks {
        match lines.last_mut() {
            Some(line) if (block.center_y - mean_y(line)).abs() <= tolerance => line.push(block),
            _ => lines.push(vec![block]),
        }
    }
    let join = |mut line: Vec<Block>| {
        line.sort_by(|a, b| a.center_x.total_cmp(&b.center_x));
        let words = line
            .into_iter()
            .map(|b| b.text)
            .filter(|text| !text.trim().is_empty());
        words.collect::<Vec<_>>().join(" ")
    };
    lines.into_iter().map(join).collect::<Vec<_>>().join("\n")
}

fn mean_y(line: &[Block]) -> f32 {
    line.iter().map(|b| b.center_y).sum::<f32>() / line.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks 20 pixels high at the given left and top positions.
    fn text(blocks: &[(&str, f32, f32)]) -> String {
        let blocks = blocks.iter().map(|(text, x, y)| Block {
            text: text.to_string(),
            center_x: x + 10.0,
            center_y: y + 10.0,
            height: 20.0,
        });
        to_plain_text(blocks.collect())
    }

    #[test]
    fn blocks_are_joined_in_reading_order() {
        assert_eq!(text(&[]), "");
        assert_eq!(text(&[("只有一行", 0.0, 0.0)]), "只有一行");
        assert_eq!(
            text(&[("World", 120.0, 10.0), ("Hello", 10.0, 12.0)]),
            "Hello World"
        );
        assert_eq!(
            text(&[("second", 10.0, 100.0), ("first", 10.0, 10.0)]),
            "first\nsecond"
        );
    }

    #[test]
    fn slightly_slanted_lines_stay_together() {
        assert_eq!(
            text(&[("a", 10.0, 10.0), ("b", 40.0, 14.0), ("c", 70.0, 18.0)]),
            "a b c"
        );
    }

    #[test]
    fn blank_blocks_are_dropped() {
        assert_eq!(text(&[("  ", 10.0, 10.0), ("kept", 40.0, 10.0)]), "kept");
    }
}

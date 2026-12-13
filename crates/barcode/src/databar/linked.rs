//! The ISO/IEC 24724 Omnidirectional linear component with its linkage flag set.

const PAIR_RADIX: u64 = 4_537_077;
const CHARACTER_RADIX: usize = 1597;

// Cumulative character count, subgroup divisor, odd-module count, maximum odd width.
const OUTSIDE: [(usize, usize, usize, usize); 5] = [
    (0, 1, 12, 8),
    (161, 10, 10, 6),
    (961, 34, 8, 4),
    (2015, 70, 6, 3),
    (2715, 126, 4, 1),
];
const INSIDE: [(usize, usize, usize, usize); 4] = [
    (0, 4, 5, 2),
    (336, 20, 7, 4),
    (1036, 48, 9, 6),
    (1516, 81, 11, 8),
];
const FINDERS: [[usize; 5]; 9] = [
    [3, 8, 2, 1, 1],
    [3, 5, 5, 1, 1],
    [3, 3, 7, 1, 1],
    [3, 1, 9, 1, 1],
    [2, 7, 4, 1, 1],
    [2, 5, 6, 1, 1],
    [2, 3, 8, 1, 1],
    [1, 5, 7, 1, 1],
    [1, 3, 9, 1, 1],
];
const WEIGHTS: [[usize; 8]; 4] = [
    [1, 3, 9, 27, 2, 6, 18, 54],
    [4, 12, 36, 29, 8, 24, 72, 58],
    [16, 48, 65, 37, 32, 17, 51, 74],
    [64, 34, 23, 69, 49, 68, 46, 59],
];

pub(super) fn linear(gtin_body: u64) -> [bool; 96] {
    let linked = 10_000_000_000_000 + gtin_body;
    let left = (linked / PAIR_RADIX) as usize;
    let right = (linked % PAIR_RADIX) as usize;
    let outside_left = character(left / CHARACTER_RADIX, true);
    let inside_left = character(left % CHARACTER_RADIX, false);
    let outside_right = character(right / CHARACTER_RADIX, true);
    let inside_right = character(right % CHARACTER_RADIX, false);

    let mut checksum = [outside_left, inside_left, outside_right, inside_right]
        .into_iter()
        .zip(WEIGHTS)
        .flat_map(|(widths, weights)| widths.into_iter().zip(weights))
        .map(|(width, weight)| width * weight)
        .sum::<usize>()
        % 79;
    // The finder pairs (0,8) and (8,0) are reserved.
    checksum += usize::from(checksum >= 8);
    checksum += usize::from(checksum >= 72);

    let widths = [1, 1]
        .into_iter()
        .chain(outside_left)
        .chain(FINDERS[checksum / 9])
        .chain(inside_left.into_iter().rev())
        .chain(inside_right)
        .chain(FINDERS[checksum % 9].into_iter().rev())
        .chain(outside_right.into_iter().rev())
        .chain([1, 1]);
    let mut row = [false; 96];
    let mut offset = 0;
    for (i, width) in widths.enumerate() {
        row[offset..offset + width].fill(i % 2 != 0);
        offset += width;
    }
    row
}

fn character(value: usize, outside: bool) -> [usize; 8] {
    let groups = if outside { &OUTSIDE[..] } else { &INSIDE[..] };
    let &(start, divisor, odd_modules, max_odd) = groups
        .iter()
        .rfind(|group| group.0 <= value)
        .expect("character groups start at zero");
    let quotient = (value - start) / divisor;
    let remainder = (value - start) % divisor;
    let (odd_rank, even_rank, modules) = if outside {
        (quotient, remainder, 16)
    } else {
        (remainder, quotient, 15)
    };
    let odd = subset(odd_rank, odd_modules, max_odd, !outside);
    let even = subset(even_rank, modules - odd_modules, 9 - max_odd, outside);
    std::array::from_fn(|i| if i % 2 == 0 { odd[i / 2] } else { even[i / 2] })
}

fn subset(rank: usize, modules: usize, widest: usize, narrow: bool) -> [usize; 4] {
    // Annex B ranks the admissible tuples lexicographically. At most 8³
    // candidates are needed for the four-element Omnidirectional subsets.
    (1..=widest)
        .flat_map(|a| (1..=widest).map(move |b| (a, b)))
        .flat_map(|(a, b)| (1..=widest).map(move |c| [a, b, c, modules.saturating_sub(a + b + c)]))
        .filter(|widths| (1..=widest).contains(&widths[3]) && (!narrow || widths.contains(&1)))
        .nth(rank)
        .expect("validated GTIN maps to an admissible DataBar subset")
}

//! The words of a share code and of the check words. Short, distinct, easy to say on a call.

/// Exactly 256, so one random byte picks one word.
pub const WORDS: [&str; 256] = [
    "acid", "acorn", "adobe", "album", "alien", "amber", "angel", "anvil", "apple", "april", "apron", "arena", "arrow", "aspen", "atlas", "atom", "attic", "audio", "autumn", "axis", "bacon", "badge",
    "badger", "bagel", "bamboo", "banjo", "barn", "basil", "basin", "beach", "beard", "beech", "beetle", "bench", "berry", "bingo", "birch", "bison", "blade", "blaze", "bloom", "bread", "brick",
    "brook", "brush", "bucket", "bugle", "cabin", "cable", "cactus", "camel", "candy", "canoe", "canyon", "cargo", "carol", "carrot", "cedar", "chalk", "charm", "cherry", "chess", "chili", "cider",
    "cinema", "circus", "clam", "clay", "cliff", "clock", "cloud", "clover", "coast", "cobalt", "cocoa", "comet", "coral", "cotton", "crane", "crater", "crown", "cube", "curry", "daisy", "denim",
    "dingo", "dock", "donut", "dragon", "drift", "drum", "dune", "eagle", "easel", "echo", "elbow", "elk", "ember", "emu", "fable", "falcon", "fern", "ferry", "fiber", "fiddle", "fig", "finch",
    "fjord", "flame", "flute", "forest", "fossil", "fox", "frost", "fudge", "galaxy", "garden", "garlic", "gecko", "gem", "ginger", "globe", "gnome", "goose", "grape", "gravy", "guitar", "gull",
    "harbor", "hazel", "heron", "hippo", "honey", "husky", "igloo", "iris", "island", "ivory", "jacket", "jade", "jaguar", "jelly", "jewel", "jigsaw", "juice", "jungle", "kayak", "kelp", "kettle",
    "kiwi", "koala", "ladder", "lagoon", "lake", "lemon", "lilac", "lily", "lime", "linen", "lion", "llama", "lotus", "lunar", "mango", "maple", "marble", "meadow", "melon", "mint", "mocha", "moose",
    "mosaic", "moss", "mural", "nectar", "needle", "noodle", "oasis", "ocean", "olive", "onion", "opal", "orbit", "orchid", "otter", "oyster", "paddle", "panda", "papaya", "parrot", "pasta", "peach",
    "pebble", "pepper", "piano", "pickle", "pilot", "pine", "plaza", "plum", "polar", "pony", "poppy", "prism", "puffin", "quartz", "quill", "quiz", "rabbit", "radio", "raven", "reef", "ribbon",
    "river", "robin", "rocket", "rose", "ruby", "saddle", "safari", "sage", "salmon", "sandal", "satin", "scarf", "shell", "silk", "sketch", "spark", "spruce", "squid", "stamp", "storm", "sugar",
    "summit", "swan", "thyme", "tiger", "toast", "topaz", "tulip", "tundra", "turtle", "valley", "velvet", "violet", "walnut", "walrus", "wave", "willow", "wizard", "yacht", "yogurt", "zebra",
    "zenith", "zinc",
];

pub fn word(index: u8) -> &'static str {
    WORDS[index as usize]
}

pub fn index_of(word: &str) -> Option<u8> {
    WORDS.binary_search(&word).ok().map(|i| i as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_sorted_and_unique_so_lookups_find_every_word() {
        assert!(WORDS.windows(2).all(|pair| pair[0] < pair[1]), "WORDS must stay sorted with no repeats");
        for (i, w) in WORDS.iter().enumerate() {
            assert_eq!(index_of(w), Some(i as u8));
        }
    }
}

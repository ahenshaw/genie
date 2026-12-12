//! What's new: changes worth telling the people who use Genie about.
//!
//! Add an entry at the top with the next `id` when something they'd notice
//! changes. Everyone sees a banner for entries newer than the last one they
//! dismissed, and Help → What's new lists them all.

pub struct Item {
    /// Increases with each entry; what "seen" is measured by.
    pub id: u32,
    pub date: &'static str,
    pub title: &'static str,
    pub body: &'static str,
}

/// Newest first.
pub const NEWS: &[Item] = &[
    Item {
        id: 6,
        date: "12 December 2026",
        title: "Add photos in the browser, and paste them",
        body: "On genie.henshaw.us, editors can now add photos and documents: choose someone, then Add on their Documents & photos card. On a phone or tablet that offers your photo library or the camera. Genie uploads it and syncs, so everyone sees it, and a person's first photo becomes their profile picture. You can also paste a copied image with Ctrl+V, in the browser or the desktop app, and it goes to whoever is selected.",
    },
    Item {
        id: 5,
        date: "11 December 2026",
        title: "Swipe to walk the tree on a phone or tablet",
        body: "On a touch screen, a quick swipe in the Tree section does what an arrow key does. The chart follows your finger: swipe left to bring in what's on the right, as → would, and swipe up to bring in what's below, as ↓ would. A slow drag still moves the chart around.",
    },
    Item {
        id: 4,
        date: "11 December 2026",
        title: "Every tree chart can be drawn sideways",
        body: "In the Tree section, choose Down or Sideways beside Ancestors · Descendants · Both. Sideways, ancestors fan out to the right and descendants to the left, so in the Both chart the centre person sits in the middle with each partner stacked beside them. The arrow keys turn with the chart: → to the father, ← to a child, ↑ ↓ to a partner or the siblings box. Genie remembers which way you like it.",
    },
    Item {
        id: 3,
        date: "10 December 2026",
        title: "Walk the tree with the arrow keys",
        body: "In the Tree section, the arrow keys walk the family: ↑ to the father (or the mother), ↓ to a child, ← → to a partner; hold Shift to go to the mother instead. Each step makes them the centre person, and the opposite key takes you back. Brothers and sisters are in the \"siblings\" box to the left: press ← to open it, ↑ ↓ to choose, and ← again to go. In the Ancestors chart, where parents fan out to the right, the keys turn a quarter: → to the father (Shift+→ the mother), ← to a child, ↓ to a partner, named in the dashed box below, and ↑ to the siblings box above. Everyone glides to their new place, so you can follow where you've moved.",
    },
    Item {
        id: 2,
        date: "10 December 2026",
        title: "Add another family's GEDCOM file to your tree",
        body: "In the desktop app, Tools → Add people from a GEDCOM file… brings everyone in another file into the tree you have open, beside the people already there; nothing is replaced. Genie then lists anyone who seems to be in both, such as a spouse, so you can merge them and join the two families. Undo takes the whole addition back out.",
    },
    Item {
    id: 1,
    date: "9 October 2026",
    title: "You can now record a divorce",
    body: "Edit a person, and in Marriages turn on Divorced next to the spouse's name. Add the date and place if you know them, or leave them blank. It shows on the timeline once saved.",
    },
];

/// The newest entry's id: what dismissing the banner marks as seen.
pub fn latest() -> u32 {
    NEWS.first().map_or(0, |n| n.id)
}

/// Entries newer than `seen`, newest first.
pub fn unseen(seen: u32) -> &'static [Item] {
    let n = NEWS.iter().take_while(|n| n.id > seen).count();
    &NEWS[..n]
}

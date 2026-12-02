//! What a session may be called, and the dishes that name one opened without a name.

/// dish names for sessions opened without one
pub const DISHES: &[&str] = &[
    "ramen",
    "gumbo",
    "taco",
    "pho",
    "paella",
    "pierogi",
    "bibimbap",
    "sushi",
    "tempura",
    "udon",
    "soba",
    "katsu",
    "gyoza",
    "okonomiyaki",
    "takoyaki",
    "onigiri",
    "teriyaki",
    "sukiyaki",
    "donburi",
    "tonkatsu",
    "yakitori",
    "mochi",
    "dango",
    "taiyaki",
    "natto",
    "miso",
    "oden",
    "shabu",
    "kimchi",
    "bulgogi",
    "japchae",
    "tteokbokki",
    "galbi",
    "kimbap",
    "dumpling",
    "baozi",
    "congee",
    "dimsum",
    "chowmein",
    "wonton",
    "mapo",
    "kungpao",
    "zongzi",
    "laksa",
    "satay",
    "rendang",
    "gadogado",
    "padthai",
    "tomyum",
    "larb",
    "banhmi",
    "banhxeo",
    "curry",
    "biryani",
    "samosa",
    "naan",
    "dosa",
    "idli",
    "vada",
    "paratha",
    "tikka",
    "korma",
    "vindaloo",
    "dal",
    "chaat",
    "pakora",
    "roti",
    "saag",
    "paneer",
    "kebab",
    "falafel",
    "hummus",
    "shawarma",
    "tabbouleh",
    "babaganoush",
    "kofta",
    "dolma",
    "baklava",
    "shakshuka",
    "mansaf",
    "couscous",
    "tagine",
    "harira",
    "injera",
    "jollof",
    "fufu",
    "bobotie",
    "bunnychow",
    "pilaf",
    "borscht",
    "blini",
    "pelmeni",
    "solyanka",
    "goulash",
    "schnitzel",
    "spaetzle",
    "bratwurst",
    "sauerkraut",
    "strudel",
    "pretzel",
    "fondue",
    "raclette",
    "rosti",
    "ratatouille",
    "cassoulet",
    "quiche",
    "crepe",
    "croissant",
    "bouillabaisse",
    "souffle",
    "risotto",
    "lasagna",
    "gnocchi",
    "carbonara",
    "ravioli",
    "tortellini",
    "pesto",
    "focaccia",
    "bruschetta",
    "arancini",
    "polenta",
    "tiramisu",
    "cannoli",
    "pizza",
    "calzone",
    "minestrone",
    "ossobuco",
    "gazpacho",
    "tortilla",
    "empanada",
    "churros",
    "croquetas",
    "pintxo",
    "tapas",
    "fabada",
    "moussaka",
    "souvlaki",
    "gyros",
    "tzatziki",
    "spanakopita",
    "feijoada",
    "coxinha",
    "pastel",
    "moqueca",
    "ceviche",
    "arepa",
    "pupusa",
    "tamale",
    "enchilada",
    "burrito",
    "quesadilla",
    "fajita",
    "nachos",
    "guacamole",
    "mole",
    "pozole",
    "tostada",
    "elote",
    "chilaquiles",
    "carnitas",
    "barbacoa",
    "poutine",
    "jambalaya",
    "etouffee",
    "cornbread",
    "grits",
    "biscuits",
    "meatloaf",
    "burger",
    "hotdog",
    "pancake",
    "waffle",
    "cobbler",
    "brisket",
    "chowder",
    "cheesesteak",
    "pasty",
    "scone",
    "crumpet",
    "haggis",
    "kedgeree",
    "trifle",
    "pavlova",
    "lamington",
    "pastrami",
    "bagel",
    "latke",
    "knish",
    "challah",
    "kugel",
    "pirozhki",
    "halva",
    "lefse",
    "smorgasbord",
    "meatballs",
    "gravlax",
    "bao",
    "ragu",
    "stroganoff",
    "ackee",
    "callaloo",
    "jerk",
    "plantain",
    "mofongo",
    "sancocho",
    "ajiaco",
    "lomo",
    "choripan",
    "asado",
    "flan",
    "churrasco",
];

/// whether `name` can name a session, and what is wrong with it if not
pub fn valid(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("a name cannot be empty".into());
    }
    if name.len() > 32 {
        return Err(format!("{name:?} is longer than 32 characters"));
    }
    if let Some(c) = name
        .chars()
        .find(|c| !matches!(c, 'a'..='z' | '0'..='9' | '-' | '_' | '.'))
    {
        return Err(format!(
            "{name:?} has {c:?}, and a name has only a-z, 0-9, -, _ and ."
        ));
    }
    if name.starts_with('-') || name.starts_with('.') {
        return Err(format!("{name:?} cannot start with - or ."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMANDS: &[&str] = &[
        "open",
        "attach",
        "detach",
        "close",
        "list",
        "ls",
        "run",
        "shell",
        "status",
        "key",
        "hosts",
        "trust",
        "forget",
        "peers",
        "authorize",
        "revoke",
        "ping",
        "route",
    ];

    #[test]
    fn about_two_hundred_dishes_are_named() {
        assert!((180..=260).contains(&DISHES.len()), "{}", DISHES.len());
    }

    #[test]
    fn every_dish_is_a_valid_name() {
        for d in DISHES {
            assert_eq!(valid(d), Ok(()), "{d}");
        }
    }

    #[test]
    fn no_dish_is_named_twice() {
        let mut seen = std::collections::HashSet::new();
        for d in DISHES {
            assert!(seen.insert(d), "{d} twice");
        }
    }

    #[test]
    fn no_dish_is_a_command_word() {
        for d in DISHES {
            assert!(!COMMANDS.contains(d), "{d}");
        }
    }

    #[test]
    fn letters_digits_and_the_three_marks_make_a_name() {
        for n in [
            "gumbo",
            "a",
            "web-1",
            "a_b",
            "v1.2",
            "0",
            "x.",
            "a".repeat(32).as_str(),
        ] {
            assert_eq!(valid(n), Ok(()), "{n}");
        }
    }

    #[test]
    fn an_empty_name_is_refused() {
        assert!(valid("").unwrap_err().contains("empty"));
    }

    #[test]
    fn a_name_over_32_characters_is_refused() {
        assert!(valid(&"a".repeat(33)).unwrap_err().contains("32"));
    }

    #[test]
    fn a_name_cannot_start_with_a_dash_or_a_dot() {
        for n in ["-a", "--", ".", ".hidden", ".."] {
            assert!(valid(n).unwrap_err().contains("start"), "{n}");
        }
    }

    #[test]
    fn capitals_spaces_and_non_ascii_are_refused_and_named() {
        assert!(valid("Gumbo").unwrap_err().contains('G'));
        assert!(valid("a b").unwrap_err().contains("' '"));
        assert!(valid("ramén").unwrap_err().contains('é'));
        assert!(valid("a@b").unwrap_err().contains('@'));
    }
}

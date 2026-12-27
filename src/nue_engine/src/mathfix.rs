//! Maths normalisation.
//!
//! The online brain (Nemotron) writes proper LaTeX. The local model is much
//! smaller, so now and then it writes plain maths instead: "x^2", "(3^3)/3",
//! "sin(x)", "a <= b". The window renders maths with MathJax, so plain maths
//! shows up as plain text and the two brains do not look the same.
//!
//! This turns the plain maths into the same LaTeX the online brain uses.
//! Text that is already LaTeX is never touched.
//!
//! The answer arrives piece by piece, so the rewriting has to work while the
//! text is still being written. A piece of maths only becomes maths once it
//! is finished, so the module also says how much of the text is finished and
//! can be sent on. Everything else waits until it is clear what it is, so
//! nothing ever has to be taken back.

/// The maths functions that get a LaTeX command.
const CALL_FUNCS: &[&str] = &[
    "arcsin", "arccos", "arctan", "arcsinh", "arccosh", "arctanh",
    "sinh", "cosh", "tanh", "sin", "cos", "tan", "cot", "sec", "csc",
    "log", "ln", "exp", "lim", "max", "min", "det", "gcd", "lcm",
];

/// The functions that take a root.
const ROOT_FUNCS: &[&str] = &["sqrt"];

/// The Greek letters that get a LaTeX command.
const GREEK: &[&str] = &[
    "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta",
    "iota", "kappa", "lambda", "mu", "nu", "xi", "omicron", "pi", "rho",
    "sigma", "tau", "upsilon", "phi", "chi", "psi", "omega",
];

/// The relations that get a LaTeX command.
const RELATIONS: &[(&str, &str)] = &[
    ("<=", "\\leq"),
    (">=", "\\geq"),
    ("!=", "\\neq"),
    ("~=", "\\approx"),
    ("==", "="),
];

/// How long a LaTeX region may be before it is treated as ordinary text.
const MAX_LATEX_REGION: usize = 200;

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Is this the name of a maths function?
fn is_func(word: &str) -> bool {
    CALL_FUNCS.contains(&word) || ROOT_FUNCS.contains(&word)
}

/// Is this a character that can join a maths expression?
fn is_op_char(c: char) -> bool {
    matches!(c, '^' | '=' | '/' | '*' | '+' | '-' | '<' | '>' | '!' | '~')
}

/// How the text that was just read could still change.
enum Growth {
    /// It is settled, whatever comes after it.
    Settled,
    /// It could still turn into maths.
    Maths,
    /// It is a word that could still grow into another word, such as "sq"
    /// on its way to "sqrt".
    Word,
    /// It is a LaTeX command, which can still take another group, such as
    /// the second half of a \frac.
    Command,
}

/// What the text at a position turned out to be.
enum Found {
    /// Plain text of this many characters.
    Plain(usize, Growth),
    /// A maths expression of this many characters, with its LaTeX.
    Math(usize, String),
    /// A piece of LaTeX the model wrote without any delimiters, such as
    /// "\frac{d}{dx}".
    Latex(usize, String),
    /// A piece of LaTeX the model wrote with delimiters, such as "$x^2$".
    Region(usize, String),
    /// More text is needed before it can be told.
    Wait,
}

/// One term of a maths expression.
struct Term {
    /// How many characters of the source it covers.
    len: usize,
    /// The LaTeX it becomes.
    text: String,
    /// A function call such as \sin(x).
    call: bool,
    /// A bracketed group whose contents are maths.
    inner_math: bool,
    /// A number or a bracketed group, which can be multiplied by what
    /// follows without a sign.
    value: bool,
    /// A bracketed group.
    #[allow(dead_code)]
    group: bool,
    /// The term looks like maths and not like a word. A single letter is a
    /// variable, a longer name is usually just a word.
    mathy: bool,
}

/// What came back from reading a term.
enum TermResult {
    Ok(Term),
    /// The term is not finished yet.
    Wait,
    /// This is not a term at all.
    No,
}

/// What the text at a position is: a date, not a date, or still undecided.
enum DateState {
    /// A date of this many characters.
    Date(usize),
    /// Not a date.
    NotDate,
    /// It could still turn into a date.
    Undecided,
}

/// What the LaTeX at a position is.
enum LatexState {
    /// A LaTeX region of this many characters, with the number of
    /// characters the delimiters take up.
    Region(usize, usize),
    /// A region that has not been closed yet.
    Open,
    /// Not LaTeX.
    None,
}

// ── Dates ──────────────────────────────────────────────────────────────────
//
// A date such as 12/25/2026 is not a fraction. The trouble is that "12/25"
// could still become one, so it cannot be decided until the text says what
// comes next.

fn date_state(chars: &[char], i: usize, final_text: bool) -> DateState {
    let n = chars.len();
    if i >= n || !chars[i].is_ascii_digit() {
        return DateState::NotDate;
    }

    // The first number.
    let mut j = i;
    while j < n && chars[j].is_ascii_digit() {
        j += 1;
    }
    if j >= n {
        // The number could still grow into a date.
        return if final_text {
            DateState::NotDate
        } else {
            DateState::Undecided
        };
    }
    if chars[j] != '/' {
        return DateState::NotDate;
    }

    // The second number.
    let mut k = j + 1;
    let second = k;
    while k < n && chars[k].is_ascii_digit() {
        k += 1;
    }
    if k == second {
        return DateState::NotDate;
    }
    if k >= n {
        return if final_text {
            DateState::NotDate
        } else {
            DateState::Undecided
        };
    }
    if chars[k] != '/' {
        // A fraction, and it will stay a fraction.
        return DateState::NotDate;
    }

    // The third number, the year.
    let mut m = k + 1;
    let third = m;
    while m < n && chars[m].is_ascii_digit() {
        m += 1;
    }
    if m == third {
        return DateState::NotDate;
    }
    let digits = (j - i) + (k - second) + (m - third);
    if digits < 4 {
        return DateState::NotDate;
    }
    if m >= n && !final_text {
        // The year could still grow.
        return DateState::Undecided;
    }
    DateState::Date(m - i)
}

// ── LaTeX that is already there ────────────────────────────────────────────
//
// Maths that is already written in LaTeX is left exactly as it is.

fn latex_state(chars: &[char], i: usize) -> LatexState {
    let n = chars.len();
    if i >= n {
        return LatexState::None;
    }

    let (close, open) = if chars[i] == '\\' && i + 1 < n {
        match chars[i + 1] {
            '[' => ("\\]", 2),
            '(' => ("\\)", 2),
            _ => return LatexState::None,
        }
    } else if chars[i] == '$' {
        if i + 1 < n && chars[i + 1] == '$' {
            ("$$", 2)
        } else {
            ("$", 1)
        }
    } else {
        return LatexState::None;
    };

    let rest: String = chars[i + open..].iter().collect();
    match rest.find(close) {
        Some(at) => LatexState::Region(i + open + at + close.len() - i, open),
        None => {
            // A region that has not been closed yet. A very long run without
            // a closing sign is not maths, it is a dollar sign in the text.
            if rest.len() > MAX_LATEX_REGION {
                LatexState::None
            } else {
                LatexState::Open
            }
        }
    }
}

// ── Reading the maths ──────────────────────────────────────────────────────

/// A name right after a number or a group can be an implicit
/// multiplication, as in "(1/3)x^3".
///
/// It only counts when a sign follows the name, so that ordinary words are
/// left alone.
fn implicit_term(chars: &[char], i: usize) -> Option<(usize, String)> {
    let n = chars.len();
    if i >= n || !chars[i].is_ascii_alphabetic() {
        return None;
    }
    let mut j = i;
    while j < n && is_name_char(chars[j]) {
        j += 1;
    }
    // Only a short name, such as the x in 2x.
    if j - i > 2 || j >= n {
        return None;
    }
    let next = chars[j];
    if next != '^' && next != '+' && next != '-' && next != '*' && next != '/' && next != '=' {
        return None;
    }
    let word: String = chars[i..j].iter().collect();
    if is_func(&word) {
        return None;
    }
    let text = if GREEK.contains(&word.as_str()) {
        format!("\\{word}")
    } else {
        word
    };
    Some((j - i, text))
}

/// The LaTeX commands the model writes without any delimiters.
const LATEX_COMMANDS: &[&str] = &[
    "frac", "sqrt", "int", "sum", "prod", "lim", "partial", "boxed",
    "cdot", "times", "pm", "leq", "geq", "neq", "approx", "infty", "ldots",
    "begin", "end", "displaystyle", "binom",
];

/// What a LaTeX command turned out to be.
enum Command {
    /// A command of this many characters, with its LaTeX.
    Found(usize, String),
    /// The command is not finished yet.
    Wait,
    /// This is not a LaTeX command.
    None,
}

/// Read a LaTeX command that the model wrote without any delimiters.
///
/// The maths inside the command is rewritten as well, so that
/// "\frac{cos^2(x)}{1}" becomes "\frac{\cos^{2}(x)}{1}".
fn latex_command(chars: &[char], i: usize, final_text: bool) -> Command {
    let n = chars.len();
    if i + 1 >= n {
        // A backslash at the very end may still grow into a command such as
        // "\frac", so while the answer is still being written the text has
        // to wait. Cutting here would send a bare backslash to the window and
        // then change it when the rest of the command arrives.
        if chars[i] == '\\' && !final_text {
            return Command::Wait;
        }
        return Command::None;
    }
    if chars[i] != '\\' || !chars[i + 1].is_ascii_alphabetic() {
        return Command::None;
    }
    let mut j = i + 1;
    while j < n && chars[j].is_ascii_alphabetic() {
        j += 1;
    }
    let name: String = chars[i + 1..j].iter().collect();

    // The name might still grow ("\fr" can still become "\frac"), so the
    // text waits until the name is finished.
    if j >= n && !final_text {
        return Command::Wait;
    }

    // A Greek letter or a function, such as "\pi" or "\sin(x)".
    if GREEK.contains(&name.as_str()) || CALL_FUNCS.contains(&name.as_str()) {
        let mut end = j;
        let mut k = j;
        while k < n && chars[k].is_whitespace() {
            k += 1;
        }
        if k < n && chars[k] == '(' {
            match read_balanced(chars, k) {
                Some((len, _)) => end = k + len,
                None => return Command::Wait,
            }
        }
        let text: String = chars[i..end].iter().collect();
        return Command::Found(end - i, text);
    }

    if !LATEX_COMMANDS.contains(&name.as_str()) {
        return Command::None;
    }

    // An environment such as "\begin{aligned} ... \end{aligned}".
    if name == "begin" {
        return latex_environment(chars, i);
    }

    // The arguments, such as the two of \frac{1}{2}.
    let mut text = format!("\\{name}");
    let mut end = j;
    loop {
        let mut k = end;
        while k < n && chars[k].is_whitespace() {
            k += 1;
        }
        if k < n && chars[k] == '{' {
            match read_balanced(chars, k) {
                Some((len, inner)) => {
                    let (inner_text, _) = scan_text(&inner, false);
                    text.push_str(&format!("{{{inner_text}}}"));
                    end = k + len;
                    continue;
                }
                None => return Command::Wait,
            }
        }
        break;
    }
    Command::Found(end - i, text)
}

/// Read a whole LaTeX environment, from "\begin" to the matching "\end".
fn latex_environment(chars: &[char], i: usize) -> Command {
    let n = chars.len();
    let mut j = i + 1;
    while j < n && chars[j].is_ascii_alphabetic() {
        j += 1;
    }
    let mut k = j;
    while k < n && chars[k].is_whitespace() {
        k += 1;
    }
    if k >= n || chars[k] != '{' {
        return Command::Wait;
    }
    let (name_len, name) = match read_balanced(chars, k) {
        Some(v) => v,
        None => return Command::Wait,
    };
    let body_start = k + name_len;

    // The "\end" that closes it.
    let rest: String = chars[body_start..].iter().collect();
    let at = match rest.find("\\end") {
        Some(a) => a,
        None => return Command::Wait,
    };
    let end_start = body_start + at;

    // The name of the environment at the end.
    let mut e = end_start + 4;
    while e < n && chars[e].is_ascii_alphabetic() {
        e += 1;
    }
    let mut a = e;
    while a < n && chars[a].is_whitespace() {
        a += 1;
    }
    let end_len = if a < n && chars[a] == '{' {
        match read_balanced(chars, a) {
            Some((l, _)) => a + l,
            None => return Command::Wait,
        }
    } else {
        e
    };

    // The body is written in LaTeX, but the maths in it may be plain.
    let body: String = chars[body_start..end_start].iter().collect();
    let (body_text, _) = scan_text(&body, false);
    let text = format!(
        "\\begin{{{}}}{}\\end{{{}}}",
        name.trim(),
        body_text,
        name.trim()
    );
    Command::Found(end_len - i, text)
}

/// Is this the start of a maths expression, and if so how far does it go?
fn scan_at(chars: &[char], i: usize, final_text: bool) -> Found {
    let n = chars.len();
    if i >= n {
        return Found::Wait;
    }

    // LaTeX that is already there is copied over as it is, but the maths
    // inside it is rewritten, so that "2*x" becomes "2 \cdot x".
    match latex_state(chars, i) {
        LatexState::Region(len, open) => {
            let close = open;
            let inner: String = chars[i + open..i + len - close].iter().collect();
            let (inner_text, _) = scan_text(&inner, false);
            let text = format!(
                "{}{}{}",
                chars[i..i + open].iter().collect::<String>(),
                inner_text,
                chars[i + len - close..i + len].iter().collect::<String>()
            );
            return Found::Region(len, text);
        }
        LatexState::Open => return Found::Wait,
        LatexState::None => {}
    }

    // LaTeX the model wrote without any delimiters, such as "\frac{d}{dx}".
    match latex_command(chars, i, final_text) {
        Command::Found(len, text) => return Found::Latex(len, text),
        Command::Wait => return Found::Wait,
        Command::None => {}
    }

    // A date is plain text.
    match date_state(chars, i, final_text) {
        DateState::Date(len) => return Found::Plain(len, Growth::Settled),
        DateState::Undecided => return Found::Wait,
        DateState::NotDate => {}
    }

    // The first term.
    let first = match read_term(chars, i, final_text) {
        TermResult::Ok(t) => t,
        TermResult::Wait => return Found::Wait,
        // Not a term at all, so it is a sign or a space.
        TermResult::No => return Found::Plain(1, Growth::Settled),
    };

    // A region that starts with a plain word is prose, not maths, so it ends
    // with that word: "is - sin(x)" is not one expression.
    if !first.mathy {
        return Found::Plain(first.len, Growth::Word);
    }

    let mut len = first.len;
    let mut parts: Vec<String> = vec![first.text.clone()];
    let mut ops: Vec<String> = Vec::new();
    let mut j = i + len;
    // A number or a group can be multiplied by what follows without a sign.
    let mut can_multiply = first.value;

    // The rest of the expression: term (op term)*
    loop {
        let k = skip_space(chars, j);
        if k >= n {
            // The text ends here, so more could still join the expression.
            if !final_text {
                return Found::Wait;
            }
            break;
        }
        let (op_len, op) = match read_operator(chars, k) {
            Some(o) => o,
            None => {
                // No sign, but a name right after a number or a group can be
                // an implicit multiplication, as in "(1/3)x^3".
                if can_multiply {
                    match implicit_term(chars, k) {
                        Some((term_len, term)) => {
                            ops.push("\\cdot".to_string());
                            parts.push(term);
                            j = k + term_len;
                            len = j - i;
                            can_multiply = false;
                            continue;
                        }
                        None => {}
                    }
                }
                break;
            }
        };
        let after = skip_space(chars, k + op_len);
        let term = match read_term(chars, after, final_text) {
            TermResult::Ok(t) => t,
            TermResult::Wait => return Found::Wait,
            TermResult::No => {
                // The operator is there but its second half is not.
                if !final_text {
                    return Found::Wait;
                }
                break;
            }
        };
        ops.push(op);
        parts.push(term.text.clone());
        j = after + term.len;
        len = j - i;
        can_multiply = term.value;
    }

    // Is this maths at all? It has to look like maths and not like a bit of
    // prose with a stray sign in it.
    let text = parts.join(" ");
    let has_digit = text.chars().any(|c| c.is_ascii_digit());
    let greek = GREEK.iter().any(|g| contains_word(&text, g));
    let relation = ops
        .iter()
        .any(|o| *o == "\\leq" || *o == "\\geq" || *o == "\\neq" || *o == "\\approx");
    // A fraction of two short names, as in "d/dx", is maths as well.
    let short_fraction = ops.iter().any(|o| o == "/")
        && parts.len() >= 2
        && is_short_name(&parts[0], 1)
        && is_short_name(&parts[1], 3);
    let is_math = first.call
        || first.inner_math
        || (!ops.is_empty() && (has_digit || greek || relation || short_fraction))
        || (ops.is_empty() && greek);

    // Specs, units and compound words are prose, not maths: "8GB/16GB",
    // "4GB-8GB", "2.5-inch", "Wi-Fi 6/6E". A digit glued to letters, or a real
    // word (3+ letters) as a term, means this is text.
    let slice: Vec<char> = chars[i..i + len].to_vec();
    let glued_unit = slice.windows(3).any(|w| {
        w[0].is_ascii_digit() && w[1].is_alphabetic() && w[2].is_alphabetic()
    });
    let word_term = parts.iter().any(|p| {
        !p.contains('\\')
            && !p.contains('{')
            && !p.contains('(')
            && p.chars().filter(|c| c.is_alphabetic()).count() >= 3
            && !GREEK.iter().any(|g| contains_word(p, g))
    });
    if !is_math || ((glued_unit || word_term) && !first.call) {
        return Found::Plain(len, Growth::Maths);
    }

    Found::Math(len, build_latex(&parts, &ops))
}

/// Read one term of an expression: a number, a name or a bracketed group.
fn read_term(chars: &[char], i: usize, final_text: bool) -> TermResult {
    let n = chars.len();
    if i >= n {
        return TermResult::No;
    }

    // A bracketed group keeps its brackets.
    if chars[i] == '(' || chars[i] == '{' || chars[i] == '[' {
        let close = match chars[i] {
            '(' => ')',
            '{' => '}',
            _ => ']',
        };
        return match read_balanced(chars, i) {
            Some((len, inner)) => {
                let (inner_text, inner_math) = scan_text(&inner, false);
                let inner_math = inner_math && !has_prose(&inner);
                TermResult::Ok(Term {
                    len,
                    text: format!("{}{}{}", chars[i], inner_text, close),
                    call: false,
                    inner_math,
                    value: true,
                    group: true,
                    mathy: inner_math,
                })
            }
            None => {
                if !final_text {
                    return TermResult::Wait;
                }
                // The text has run out, so the group is closed here.
                let inner: String = chars[i + 1..].iter().collect();
                let (inner_text, inner_math) = scan_text(&inner, false);
                let inner_math = inner_math && !has_prose(&inner);
                TermResult::Ok(Term {
                    len: n - i,
                    text: format!("{}{}{}", chars[i], inner_text, close),
                    call: false,
                    inner_math,
                    value: true,
                    group: true,
                    mathy: inner_math,
                })
            }
        };
    }

    // A name: letters, digits and underscores.
    if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
        let mut j = i;
        while j < n && is_name_char(chars[j]) {
            j += 1;
        }
        let word: String = chars[i..j].iter().collect();
        let before_ok = i == 0 || !is_name_char(chars[i - 1]);
        let word_len = word.chars().count();

        // A maths function: sin(x), sqrt(x) and so on.
        if before_ok && is_func(&word) {
            // The bracket may come after a space.
            let mut k = j;
            while k < n && chars[k].is_whitespace() {
                k += 1;
            }
            if k < n && chars[k] == '(' {
                return match read_balanced(chars, k) {
                    Some((len, inner)) => {
                        let (inner_text, _) = scan_text(&inner, false);
                        TermResult::Ok(Term {
                            len: k - i + len,
                            text: render_func(&word, &inner_text),
                            call: true,
                            inner_math: false,
                            value: false,
                            group: false,
                            mathy: true,
                        })
                    }
                    None => {
                        if !final_text {
                            return TermResult::Wait;
                        }
                        let inner: String = chars[k + 1..].iter().collect();
                        let (inner_text, _) = scan_text(&inner, false);
                        TermResult::Ok(Term {
                            len: n - i,
                            text: render_func(&word, &inner_text),
                            call: true,
                            inner_math: false,
                            value: false,
                            group: false,
                            mathy: true,
                        })
                    }
                };
            }
            // The name stands on its own.
            return TermResult::Ok(Term {
                len: j - i,
                text: format!("\\{word}"),
                call: false,
                inner_math: false,
                value: false,
                group: false,
                mathy: true,
            });
        }

        // A Greek letter.
        if before_ok {
            for g in GREEK {
                if *g == word {
                    return TermResult::Ok(Term {
                        len: j - i,
                        text: format!("\\{g}"),
                        call: false,
                        inner_math: false,
                        value: false,
                        group: false,
                        mathy: true,
                    });
                }
            }
        }
        return TermResult::Ok(Term {
            len: j - i,
            text: word,
            call: false,
            inner_math: false,
            value: false,
            group: false,
            // A single letter is a variable, a longer name is a word.
            mathy: word_len == 1,
        });
    }

    // A number, with any letters that hang off it such as 2x.
    if chars[i].is_ascii_digit() {
        let mut j = i;
        let mut seen_dot = false;
        while j < n {
            if chars[j].is_ascii_digit() {
                j += 1;
            } else if chars[j] == '.' && !seen_dot && j + 1 < n && is_digit(chars[j + 1]) {
                seen_dot = true;
                j += 1;
            } else if chars[j] == ',' && j + 3 < n && is_digit(chars[j + 1]) && is_digit(chars[j + 2]) && is_digit(chars[j + 3]) && (j + 4 >= n || !is_digit(chars[j + 4])) {
                j += 1;
            } else if chars[j].is_ascii_alphabetic() {
                // 2x, 3n - the letter belongs to the number.
                while j < n && chars[j].is_ascii_alphabetic() {
                    j += 1;
                }
            } else {
                break;
            }
        }
        return TermResult::Ok(Term {
            len: j - i,
            text: chars[i..j].iter().collect(),
            call: false,
            inner_math: false,
            value: true,
            group: false,
            mathy: true,
        });
    }

    TermResult::No
}

fn has_prose(inner: &str) -> bool {
    let mut word = String::new();
    let mut found = false;
    for c in inner.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_alphabetic() {
            word.push(c);
        } else {
            if word.len() >= 3 && !is_func(&word) && !GREEK.contains(&word.as_str()) && !UNITS.contains(&word.as_str()) {
                found = true;
            }
            word.clear();
        }
    }
    found
}

const UNITS: &[&str] = &["g", "kg", "mg", "cm", "mm", "km", "m", "s", "ms", "h", "hr", "Hz", "kHz", "MHz", "GHz", "GB", "MB", "KB", "TB", "N", "J", "W", "V", "A", "K", "mol", "L", "mL", "kJ", "kW", "eV", "Pa", "lb", "lbs"];

fn unit_base(term: &str) -> bool {
    UNITS.contains(&term.trim())
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

/// The LaTeX for a function and what it works on.
fn render_func(word: &str, inner: &str) -> String {
    if ROOT_FUNCS.contains(&word) {
        format!("\\sqrt{{{inner}}}")
    } else {
        format!("\\{word}({inner})")
    }
}

/// Read a bracketed group starting at `i`.
///
/// Returns its length and the text inside the brackets.
fn read_balanced(chars: &[char], i: usize) -> Option<(usize, String)> {
    let n = chars.len();
    if i >= n {
        return None;
    }
    let open = chars[i];
    let close = match open {
        '(' => ')',
        '{' => '}',
        '[' => ']',
        _ => return None,
    };
    let mut depth = 0usize;
    let mut j = i;
    while j < n {
        if chars[j] == open {
            depth += 1;
        } else if chars[j] == close {
            depth -= 1;
            if depth == 0 {
                return Some((j - i + 1, chars[i + 1..j].iter().collect()));
            }
        }
        j += 1;
    }
    None
}

/// Match an operator at `i`. Returns its length and its LaTeX.
fn read_operator(chars: &[char], i: usize) -> Option<(usize, String)> {
    let n = chars.len();
    if i >= n {
        return None;
    }
    for (op, latex) in RELATIONS {
        let o: Vec<char> = op.chars().collect();
        if i + o.len() <= n && chars[i..i + o.len()] == o[..] {
            return Some((o.len(), latex.to_string()));
        }
    }
    if chars[i] == 'x' && i > 0 && chars[i - 1] == ' ' && i + 2 < n && chars[i + 1] == ' ' && (chars[i + 2].is_ascii_digit() || chars[i + 2] == '(') {
        let mut p = i - 1;
        while p > 0 && chars[p] == ' ' { p -= 1; }
        if chars[p].is_ascii_digit() || chars[p] == ')' {
            return Some((1, "\\times".to_string()));
        }
    }
    match chars[i] {
        '^' => Some((1, "^".to_string())),
        '=' => Some((1, "=".to_string())),
        '/' => Some((1, "/".to_string())),
        '*' => {
            // A multiplication sign, but not the two stars of markdown
            // bold, which always sit next to each other.
            let before_star = i > 0 && chars[i - 1] == '*';
            let after_star = i + 1 < n && chars[i + 1] == '*';
            if !before_star && !after_star {
                Some((1, "\\cdot".to_string()))
            } else {
                None
            }
        }
        '+' => {
            if i + 2 < n && chars[i + 1] == '/' && chars[i + 2] == '-' {
                Some((3, "\\pm".to_string()))
            } else {
                Some((1, "+".to_string()))
            }
        }
        '-' => Some((1, "-".to_string())),
        _ => None,
    }
}

/// Is this a short name, such as the d in d/dx?
fn is_short_name(text: &str, max: usize) -> bool {
    let word = text.trim().strip_prefix('\\').unwrap_or(text.trim());
    let count = word.chars().count();
    count > 0 && count <= max && word.chars().all(|c| c.is_ascii_alphabetic())
}

/// The LaTeX for an expression that has been split into terms and operators.
fn build_latex(parts: &[String], ops: &[String]) -> String {
    let mut out = String::new();
    let mut unit_ctx = false;
    for (idx, term) in parts.iter().enumerate() {
        if idx == 0 {
            out.push_str(term);
            continue;
        }
        let op = &ops[idx - 1];
        if op == "^" {
            // x^2 becomes x^{2}
            out.push_str("^{");
            out.push_str(term.trim());
            out.push('}');
            continue;
        }
        if op == "/" {
            // A fraction, but only when what is on the left is a single
            // thing. Anything else is a division, not a fraction.
            let only_fractions = ops[..idx - 1].iter().all(|o| o == "/");
            if only_fractions {
                out = format!("\\frac{{{}}}{{{}}}", out.trim(), term.trim());
                continue;
            }
            out.push_str(" / ");
            if unit_ctx && unit_base(term) {
                out.push_str("\\mathrm{");
                out.push_str(term.trim());
                out.push('}');
            } else {
                out.push_str(term);
            }
            continue;
        }
        if op == "\\cdot" && unit_base(term) {
            unit_ctx = true;
            out.push_str(" \\, \\mathrm{");
            out.push_str(term.trim());
            out.push('}');
            continue;
        }
        // Every other operator is a word, so it needs room around it.
        out.push(' ');
        out.push_str(op.trim());
        out.push(' ');
        out.push_str(term);
    }
    out
}

/// Does the text contain the word on its own?
fn contains_word(text: &str, word: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len() {
        if let Some(end) = match_word(&chars, i, word) {
            let before_ok = i == 0 || !is_name_char(chars[i - 1]);
            let after_ok = end >= chars.len() || !is_name_char(chars[end]);
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

/// Match a word at `i`. Returns the position just after it.
fn match_word(chars: &[char], i: usize, word: &str) -> Option<usize> {
    let w: Vec<char> = word.chars().collect();
    if i + w.len() > chars.len() {
        return None;
    }
    for (k, c) in w.iter().enumerate() {
        if chars[i + k] != *c {
            return None;
        }
    }
    Some(i + w.len())
}

/// Skip over spaces.
fn skip_space(chars: &[char], i: usize) -> usize {
    let mut j = i;
    while j < chars.len() && chars[j].is_whitespace() {
        j += 1;
    }
    j
}

/// Is this a safe place to stop the text?
///
/// A maths expression that ends in a name, a bracket or a sign can still
/// grow, so the text cannot be sent on yet.
fn is_complete(chars: &[char], end: usize, growth: Growth, final_text: bool) -> bool {
    let n = chars.len();
    match growth {
        Growth::Settled => return true,
        Growth::Word => {
            // A word at the very end could still grow into another word,
            // such as "sq" on its way to "sqrt". Anything else is settled.
            return end < n || final_text;
        }
        Growth::Command => {
            // A command can still take another group, so it waits until the
            // next thing after it is known.
            let mut k = end;
            while k < n && chars[k].is_whitespace() {
                k += 1;
            }
            if k >= n {
                // More text could still come.
                return final_text;
            }
            return chars[k] != '{';
        }
        Growth::Maths => {}
    }
    if end >= n {
        // The text ends here, so more could still come.
        return final_text;
    }
    let c = chars[end];
    if is_name_char(c) {
        return false;
    }
    if is_op_char(c) {
        return false;
    }
    if c == '.' {
        // A full stop can be the start of a decimal number.
        return end + 1 < n && !is_digit(chars[end + 1]);
    }
    if c.is_whitespace() {
        let mut k = end;
        while k < n && chars[k].is_whitespace() {
            k += 1;
        }
        if k >= n {
            // The text ends with the space, so more could still come.
            return final_text;
        }
        let next = chars[k];
        if is_op_char(next) {
            return false;
        }
    }
    true
}

// ── The public side ────────────────────────────────────────────────────────

/// Rewrite the plain maths in the text into LaTeX.
///
/// Text that is already LaTeX, fenced code blocks (```` ```...``` ````), and
/// inline code spans (`` `...` ``) are left byte-for-byte untouched so code
/// is never corrupted by maths rewriting.
pub fn normalize(text: &str) -> String {
    if !text.contains('`') {
        return scan_text(text, true).0;
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut prose_start = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            if i > prose_start {
                out.push_str(&scan_text(&text[prose_start..i], true).0);
            }
            if text[i..].starts_with("```") {
                let after_open = i + 3;
                if let Some(rel_end) = text[after_open..].find("```") {
                    let end = after_open + rel_end + 3;
                    out.push_str(&text[i..end]);
                    i = end;
                } else {
                    out.push_str(&text[i..]);
                    i = bytes.len();
                }
            } else {
                let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                let delim = &text[i..i + tick_count];
                let after_open = i + tick_count;
                if let Some(rel_end) = text[after_open..].find(delim) {
                    let inner = &text[after_open..after_open + rel_end];
                    if !inner.contains("\n\n") {
                        let end = after_open + rel_end + tick_count;
                        out.push_str(&text[i..end]);
                        i = end;
                    } else {
                        out.push_str(delim);
                        i = after_open;
                    }
                } else {
                    out.push_str(delim);
                    i = after_open;
                }
            }
            prose_start = i;
            continue;
        }
        i += 1;
    }
    if prose_start < bytes.len() {
        out.push_str(&scan_text(&text[prose_start..], true).0);
    }
    out
}

/// Rewrite the text, and say whether any of it turned into maths.
///
/// `wrap` says whether the maths gets the \(...\) delimiters.
fn scan_text(text: &str, wrap: bool) -> (String, bool) {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut any_math = false;
    let mut i = 0usize;

    while i < chars.len() {
        match scan_at(&chars, i, true) {
            Found::Plain(len, _) => {
                out.push_str(&chars[i..i + len].iter().collect::<String>());
                i += len;
            }
            Found::Math(len, latex) => {
                if wrap {
                    out.push_str("$");
                    out.push_str(&latex);
                    out.push_str("$");
                } else {
                    out.push_str(&latex);
                }
                any_math = true;
                i += len;
                // Two maths regions side by side need a space between them,
                // or they run into each other.
                if wrap && i < chars.len() && !chars[i].is_whitespace() {
                    if let Found::Math(_, _) = scan_at(&chars, i, true) {
                        out.push(' ');
                    }
                }
            }
            Found::Latex(len, text) => {
                if wrap {
                    // An environment or a boxed result is a line of its own,
                    // so it gets the display delimiters. Everything else
                    // sits inside the sentence it was written in.
                    let display = text.starts_with("\\begin{") || text.starts_with("\\boxed");
                    if display {
                        out.push_str("$$");
                        out.push_str(&text);
                        out.push_str("$$");
                    } else {
                        out.push_str("$");
                        out.push_str(&text);
                        out.push_str("$");
                    }
                } else {
                    out.push_str(&text);
                }
                any_math = true;
                i += len;
            }
            Found::Region(len, text) => {
                // The model wrote the delimiters itself, but they are all
                // rewritten into the one form the window shows, so that
                // every answer is laid out the same way.
                out.push_str(&canonical_delimiters(&text));
                any_math = true;
                i += len;
            }
            Found::Wait => {
                // The text has run out in the middle of something.
                out.push_str(&chars[i..].iter().collect::<String>());
                break;
            }
        }
    }
    (out, any_math)
}

/// Put the delimiters of a maths region into the one form the window shows.
///
/// The models write `$$...$$`, `\[...\]`, `\(...\)` and `$...$`. They are
/// all turned into `$$...$$` for a line of its own and `$...$` inside a
/// sentence, so that the online brain and the local one give exactly the
/// same layout.
fn canonical_delimiters(text: &str) -> String {
    let (open_len, display) = if text.starts_with("$$") {
        (2usize, true)
    } else if text.starts_with("\\[") {
        (2, true)
    } else if text.starts_with("\\(") {
        (2, false)
    } else if text.starts_with('$') {
        (1, false)
    } else {
        return text.to_string();
    };
    if text.len() < open_len * 2 {
        return text.to_string();
    }
    let body = &text[open_len..text.len() - open_len];
    if display {
        format!("$${body}$$")
    } else {
        format!("${body}$")
    }
}

/// How much of the text is finished and can be sent on.
///
/// The answer is still being written, so a piece of maths at the end can
/// still change. This says where the text is safe to cut, as a byte index.
pub fn stable_prefix(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = 0usize;

    while i < n {
        let (len, growth) = match scan_at(&chars, i, false) {
            Found::Plain(len, growth) => (len, growth),
            Found::Math(len, _) => (len, Growth::Maths),
            Found::Latex(len, _) => (len, Growth::Command),
            Found::Region(len, _) => (len, Growth::Settled),
            Found::Wait => return byte_index(&chars, i),
        };
        if !is_complete(&chars, i + len, growth, false) {
            // The maths is still being written.
            return byte_index(&chars, i);
        }
        i += len;
    }
    byte_index(&chars, n)
}

/// The byte index of a place in the text.
fn byte_index(chars: &[char], count: usize) -> usize {
    chars[..count].iter().map(|c| c.len_utf8()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_plain_prose_alone() {
        assert_eq!(normalize("The speed of light is fast."), "The speed of light is fast.");
        assert_eq!(normalize("Well-known things."), "Well-known things.");
        assert_eq!(normalize("See the README.md file."), "See the README.md file.");
        assert_eq!(normalize("Step 1: do this"), "Step 1: do this");
        assert_eq!(normalize("It is well-known."), "It is well-known.");
        assert_eq!(normalize("Call me at 9 o'clock."), "Call me at 9 o'clock.");
    }

    #[test]
    fn leaves_real_latex_alone() {
        assert_eq!(normalize("\\[ a = b \\]"), "$$ a = b $$");
        assert_eq!(normalize("$$\\pi$$"), "$$\\pi$$");
        // The maths inside is tidied up, but it still says the same thing.
        assert_eq!(normalize("$x^2$"), "$x^{2}$");
    }

    #[test]
    fn gives_delimiters_to_latex_without_them() {
        // LaTeX without delimiters is not shown as maths, so it gets them.
        assert_eq!(normalize("\\frac{1}{2}"), "$\\frac{1}{2}$");
        assert_eq!(
            normalize("\\begin{aligned} a &= b \\end{aligned}"),
            "$$\\begin{aligned} a &= b \\end{aligned}$$"
        );
    }

    #[test]
    fn rewrites_the_maths_inside_latex() {
        assert_eq!(
            normalize("\\frac{cos^2(x)}{1}"),
            "$\\frac{\\cos^{2}(x)}{1}$"
        );
    }

    #[test]
    fn rewrites_the_maths_inside_the_delimiters_of_the_model() {
        assert_eq!(normalize("$2*x + 7$"), "$2 \\cdot x + 7$");
        assert_eq!(normalize("\\[ A = \\pi r^2 \\]"), "$$ A = \\pi r^{2} $$");
    }

    #[test]
    fn rewrites_powers() {
        assert_eq!(normalize("x^2"), "$x^{2}$");
        assert_eq!(normalize("x^10 + 1"), "$x^{10} + 1$");
    }

    #[test]
    fn rewrites_fractions() {
        assert_eq!(normalize("(3^3)/3"), "$\\frac{(3^{3})}{3}$");
        assert_eq!(normalize("1/2"), "$\\frac{1}{2}$");
    }

    #[test]
    fn rewrites_functions_and_greek() {
        assert_eq!(normalize("sin(x)"), "$\\sin(x)$");
        assert_eq!(normalize("y = 2*pi"), "$y = 2 \\cdot \\pi$");
    }

    #[test]
    fn rewrites_relations() {
        assert_eq!(normalize("a <= b"), "$a \\leq b$");
        assert_eq!(normalize("a != b"), "$a \\neq b$");
    }

    #[test]
    fn rewrites_roots_and_integrals() {
        assert_eq!(normalize("sqrt(x^2 + y^2)"), "$\\sqrt{x^{2} + y^{2}}$");
    }

    #[test]
    fn leaves_dates_alone() {
        assert_eq!(normalize("12/25/2026"), "12/25/2026");
        assert_eq!(normalize("on 12/25/2026 we met"), "on 12/25/2026 we met");
    }

    #[test]
    fn leaves_markdown_bold_alone() {
        assert_eq!(normalize("**important**"), "**important**");
    }

    #[test]
    fn leaves_words_alone() {
        assert_eq!(normalize("the log of 2"), "the log of 2");
        assert_eq!(normalize("a max of 3"), "a max of 3");
        assert_eq!(normalize("well known"), "well known");
    }

    #[test]
    fn joins_implicit_multiplication() {
        assert_eq!(
            normalize("x^2 = (1/3)x^3 + C"),
            "$x^{2} = (\\frac{1}{3}) \\cdot x^{3} + C$"
        );
    }

    #[test]
    fn leaves_words_after_numbers_alone() {
        assert_eq!(normalize("(5) follows the rule"), "(5) follows the rule");
        assert_eq!(normalize("step 3 (see below)"), "step 3 (see below)");
    }

    /// The rewriting has to be stable while the answer is streamed: the
    /// part that stable_prefix says is finished never changes, so it can be
    /// sent on and the rest can still be written.
    #[test]
    fn the_final_part_never_changes() {
        let samples = [
            "The integral of x^2 from 0 to 3 is (3^3)/3 = 9.",
            "Use sqrt(x^2 + y^2) and sin(x) with pi.",
            "The area of a circle is pi * r^2 where r = 5.",
            "Let f(x) = x^2 + 2x and g(x) = sqrt(x).",
            "So the answer is 42, which is a fine number.",
            "Costs were 12/25 dollars each, or about 3.50 each.",
            "Divide both sides: \\frac{2*x}{2} = \\frac{12}{2} gives x = 6.",
            "A fraction \\frac{a}{b} and a root \\sqrt{c} in one line.",
        ];
        for text in samples {
            let chars: Vec<char> = text.chars().collect();
            for len in 1..=chars.len() {
                let short: String = chars[..len].iter().collect();
                let cut = stable_prefix(&short);
                // What is declared finished has to stay the same when the
                // rest of the text arrives.
                let before = normalize(&short[..cut]);
                let mut longer = short.clone();
                longer.push_str(&chars[len..].iter().collect::<String>());
                let after = normalize(&longer);
                assert!(
                    after.starts_with(&before),
                    "not stable at {} for {:?}: {:?} vs {:?}",
                    len,
                    text,
                    before,
                    after
                );
            }
        }
    }

    #[test]
    fn leaves_fenced_and_inline_code_untouched() {
        let code = concat!(
            "Here is Flappy Bird in `flappy.html` where x^2 is prose math:\n",
            "```html\n",
            "<style>* { margin: 0; padding: 0; }</style>\n",
            "<script>\n",
            "const W = 360, H = 640;\n",
            "function reset() {\n",
            "  bird = { x: 90, y: H / 2, vy: 0 };\n",
            "  bird.rot = Math.max(-0.6, Math.min(1.2, bird.vy * 0.08));\n",
            "  for (let i = pipes.length - 1; i >= 0; i--) {\n",
            "    const cx = (frame * 0.3 + i * 130) % (W + 80);\n",
            "  }\n",
            "  const msg = `Score: ${score}`;\n",
            "}\n",
            "</script>\n",
            "```\n",
            "And after code, a <= b still renders as math."
        );
        let out = normalize(code);
        assert!(out.contains("const W = 360, H = 640;"), "got: {out}");
        assert!(out.contains("y: H / 2"), "got: {out}");
        assert!(out.contains("Math.max(-0.6, Math.min(1.2, bird.vy * 0.08))"), "got: {out}");
        assert!(out.contains("i >= 0"), "got: {out}");
        assert!(out.contains("i * 130"), "got: {out}");
        assert!(out.contains("const msg = `Score: ${score}`;"), "got: {out}");
        assert!(out.contains("function reset() {"), "got: {out}");
        assert!(out.contains("`flappy.html`"), "got: {out}");
        assert!(out.contains("$x^{2}$"), "prose math before code should normalize: {out}");
        assert!(out.contains("$a \\leq b$"), "prose math after code should normalize: {out}");
    }

}
#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn leaves_specs_and_units_as_prose() {
        for s in ["supports 8GB/16GB, max it out.", "a 2.5-inch SATA drive", "from 4GB to 8GB"] {
            assert_eq!(normalize(s), s, "{s}");
        }
    }

    #[test]
    fn dbg_user_cases() {
        for s in ["White dwarf: ~10^6 g/cm^3 (roughly 10^5 to 10^7 depending on the star). 2,000 cm^3 x 10^6 g/cm^3 = 2 x 10^9 g","Red giant ~0.1 to 1 g/cm^3. Neutron star: ~10^14 g/cm^3, ~2 x 10^11 metric tons.","V = pi r^2 h = 22/7 * 7^2 * 14 = 2156 cm^3"] {
            println!("IN : {}\nOUT: {}\n", s, normalize(s));
        }
    }
}

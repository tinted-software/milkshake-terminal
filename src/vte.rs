use compact_str::CompactString;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamedColor {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Intensity {
    Normal,
    Dim,
    Bright,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StandardColor {
    pub color: NamedColor,
    pub intensity: Intensity,
}

impl NamedColor {
    pub fn new(color: u16) -> Option<Self> {
        let color = match color {
            0 => Self::Black,
            1 => Self::Red,
            2 => Self::Green,
            3 => Self::Yellow,
            4 => Self::Blue,
            5 => Self::Magenta,
            6 => Self::Cyan,
            7 => Self::White,
            _ => return None,
        };

        Some(color)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnsiColor {
    Standard(StandardColor),
    Index(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShellIntegrationEvent {
    PromptStart,
    PromptEnd,
    CommandOutputStart,
    CommandFinished(Option<i32>),
    CommandLine(String),
    Property { key: String, value: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VteEvent {
    Echo(char),
    LineFeed,
    Backspace,
    Goto(Position),
    GotoX(u32),
    GotoY(u32),
    LineUp(u32),
    LineDown(u32),
    MoveUp(u32),
    MoveDown(u32),
    MoveLeft(u32),
    MoveRight(u32),
    ScrollUp(u32),
    ScrollDown(u32),
    SaveCursorPosition,
    RestoreCursorPosition,
    EnableAlternativeBuffer,
    DisableAlternativeBuffer,
    EnableBracketedPaste,
    DisableBracketedPaste,
    EnableFocusReporting,
    DisableFocusReporting,
    ReportCursorPosition,
    ReportDeviceAttributes,
    ReportVersion,
    Reset,
    Bold,
    Dim,
    NormalIntensity,
    Italic,
    NotItalic,
    Underline,
    NotUnderline,
    Reverse,
    NotReverse,
    Strikethrough,
    NotStrikethrough,
    Foreground(AnsiColor),
    ResetForeground,
    Background(AnsiColor),
    ResetBackground,
    SetTitle(CompactString),
    RemoveTitle,
    SetCwd(String),
    ShellIntegration(ShellIntegrationEvent),
    Image(CompactString),
    ClearLeft,
    ClearRight,
    ClearLine,
    ClearUp,
    ClearDown,
    ClearAll,
    ClearEverything,
    EnableMouseMode(MouseMode),
    DisableMouseMode(MouseMode),
    InsertLine(u32),
    DeleteLine(u32),
    InsertCharacter(u32),
    DeleteCharacter(u32),
    EraseCharacter(u32),
    FullReset,
    ShowCursor,
    HideCursor,
    SetCursorStyle(u32),
    SetMargin {
        top: Option<u32>,
        bottom: Option<u32>,
    },
    Index,
    ReverseIndex,
    NextLine,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseMode {
    None,
    Normal,       // 1000
    ButtonMotion, // 1002
    AnyMotion,    // 1003
    Sgr,          // 1006 (Protocol)
}

pub trait VteHandler {
    fn vte_event(&mut self, event: VteEvent) {
        let _event = event;
    }
}

struct Performer<T: VteHandler> {
    state: T,
    is_alt_charset: bool,
}

pub struct Vte<T: VteHandler> {
    parser: vte::Parser<4096>,
    performer: Performer<T>,
}

impl<T: VteHandler> Vte<T> {
    pub fn new(handler: T) -> Self {
        let parser = vte::Parser::<4096>::new_with_size();
        let performer = Performer::new(handler);

        Self { parser, performer }
    }

    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.performer, bytes);
    }
}

impl<T: VteHandler> Performer<T> {
    pub fn new(state: T) -> Self {
        Self {
            state,
            is_alt_charset: false,
        }
    }

    pub fn sgr_flat(&mut self, params: Vec<u16>) {
        if params.is_empty() {
            self.state.vte_event(VteEvent::Reset);
            return;
        }

        let mut i = 0;
        while i < params.len() {
            let param = params[i];
            match param {
                0 => self.state.vte_event(VteEvent::Reset),

                1 => self.state.vte_event(VteEvent::Bold),
                2 => self.state.vte_event(VteEvent::Dim),
                3 => self.state.vte_event(VteEvent::Italic),
                4 => self.state.vte_event(VteEvent::Underline),
                7 => self.state.vte_event(VteEvent::Reverse),
                9 => self.state.vte_event(VteEvent::Strikethrough),
                22 => self.state.vte_event(VteEvent::NormalIntensity),
                23 => self.state.vte_event(VteEvent::NotItalic),
                24 => self.state.vte_event(VteEvent::NotUnderline),
                27 => self.state.vte_event(VteEvent::NotReverse),
                29 => self.state.vte_event(VteEvent::NotStrikethrough),

                30..=37 => {
                    if let Some(color) = NamedColor::new(param - 30) {
                        self.state
                            .vte_event(VteEvent::Foreground(AnsiColor::Standard(StandardColor {
                                color,
                                intensity: Intensity::Normal,
                            })));
                    }
                }

                38 => {
                    i += 1;
                    if let Some(mode) = params.get(i) {
                        match mode {
                            5 => {
                                i += 1;
                                if let Some(index) = params.get(i) {
                                    self.state.vte_event(VteEvent::Foreground(AnsiColor::Index(
                                        *index as u8,
                                    )));
                                }
                            }
                            2 => {
                                i += 1;
                                let r = params.get(i).copied().unwrap_or(0);
                                i += 1;
                                let g = params.get(i).copied().unwrap_or(0);
                                i += 1;
                                let b = params.get(i).copied().unwrap_or(0);
                                self.state.vte_event(VteEvent::Foreground(AnsiColor::Rgb(
                                    r as u8, g as u8, b as u8,
                                )));
                            }
                            _ => {}
                        }
                    }
                }

                39 => self.state.vte_event(VteEvent::ResetForeground),

                40..=47 => {
                    if let Some(color) = NamedColor::new(param - 40) {
                        self.state
                            .vte_event(VteEvent::Background(AnsiColor::Standard(StandardColor {
                                color,
                                intensity: Intensity::Normal,
                            })));
                    }
                }

                48 => {
                    i += 1;
                    if let Some(mode) = params.get(i) {
                        match mode {
                            5 => {
                                i += 1;
                                if let Some(index) = params.get(i) {
                                    self.state.vte_event(VteEvent::Background(AnsiColor::Index(
                                        *index as u8,
                                    )));
                                }
                            }
                            2 => {
                                i += 1;
                                let r = params.get(i).copied().unwrap_or(0);
                                i += 1;
                                let g = params.get(i).copied().unwrap_or(0);
                                i += 1;
                                let b = params.get(i).copied().unwrap_or(0);
                                self.state.vte_event(VteEvent::Background(AnsiColor::Rgb(
                                    r as u8, g as u8, b as u8,
                                )));
                            }
                            _ => {}
                        }
                    }
                }

                49 => self.state.vte_event(VteEvent::ResetBackground),

                90..=97 => {
                    if let Some(color) = NamedColor::new(param - 90) {
                        self.state
                            .vte_event(VteEvent::Foreground(AnsiColor::Standard(StandardColor {
                                color,
                                intensity: Intensity::Bright,
                            })));
                    }
                }

                100..=107 => {
                    if let Some(color) = NamedColor::new(param - 100) {
                        self.state
                            .vte_event(VteEvent::Background(AnsiColor::Standard(StandardColor {
                                color,
                                intensity: Intensity::Bright,
                            })));
                    }
                }

                _ => {}
            }
            i += 1;
        }
    }
}

impl<T: VteHandler> vte::Perform for Performer<T> {
    fn print(&mut self, character: char) {
        let character = if self.is_alt_charset {
            match character {
                '_' => ' ',
                'a' => '▒',
                'b' => '␉',
                'c' => '␌',
                'd' => '␍',
                'e' => '␊',
                'f' => '°',
                'g' => '±',
                'h' => '␤',
                'i' => '␋',
                'j' => '┘',
                'k' => '┐',
                'l' => '┌',
                'm' => '└',
                'n' => '┼',
                'o' => '⎺',
                'p' => '⎻',
                'q' => '─',
                'r' => '⎼',
                's' => '⎽',
                't' => '├',
                'u' => '┤',
                'v' => '┴',
                'w' => '┬',
                'x' => '│',
                'y' => '≤',
                'z' => '≥',
                '{' => 'π',
                '|' => '≠',
                '}' => '£',
                '~' => '·',
                _ => character,
            }
        } else {
            character
        };
        self.state.vte_event(VteEvent::Echo(character));
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\t' => self.state.vte_event(VteEvent::Echo('\t')),
            b'\x08' => self.state.vte_event(VteEvent::Backspace),
            b'\r' => self.state.vte_event(VteEvent::GotoX(0)),
            b'\n' | b'\x0b' | b'\x0c' => self.state.vte_event(VteEvent::LineFeed),
            0x0E => self.is_alt_charset = true,
            0x0F => self.is_alt_charset = false,
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        let Some(param) = params.first() else {
            return;
        };

        match *param {
            b"0" | b"2" => match params.get(1) {
                Some(title) if !title.is_empty() => self
                    .state
                    .vte_event(VteEvent::SetTitle(CompactString::from_utf8_lossy(title))),
                _ => self.state.vte_event(VteEvent::RemoveTitle),
            },
            b"7" => {
                if let Some(uri_bytes) = params.get(1) {
                    let uri = String::from_utf8_lossy(uri_bytes);
                    if let Some(path) = parse_osc7_path(&uri) {
                        self.state.vte_event(VteEvent::SetCwd(path));
                    }
                }
            }
            b"633" => {
                let Some(kind) = params.get(1) else {
                    return;
                };
                match *kind {
                    b"A" => self.state.vte_event(VteEvent::ShellIntegration(
                        ShellIntegrationEvent::PromptStart,
                    )),
                    b"B" => self
                        .state
                        .vte_event(VteEvent::ShellIntegration(ShellIntegrationEvent::PromptEnd)),
                    b"C" => self.state.vte_event(VteEvent::ShellIntegration(
                        ShellIntegrationEvent::CommandOutputStart,
                    )),
                    b"D" => {
                        let exit_code = params
                            .get(2)
                            .and_then(|b| std::str::from_utf8(b).ok())
                            .and_then(|s| s.trim().parse::<i32>().ok());
                        self.state.vte_event(VteEvent::ShellIntegration(
                            ShellIntegrationEvent::CommandFinished(exit_code),
                        ));
                    }
                    b"E" => {
                        let raw = params
                            .get(2)
                            .map(|b| String::from_utf8_lossy(b))
                            .unwrap_or_default();
                        let cmd = osc_633_unescape(raw.as_ref());
                        self.state.vte_event(VteEvent::ShellIntegration(
                            ShellIntegrationEvent::CommandLine(cmd),
                        ));
                    }
                    b"P" => {
                        if let Some(prop_bytes) = params.get(2) {
                            let prop = String::from_utf8_lossy(prop_bytes);
                            if let Some((key, val)) = prop.split_once('=') {
                                self.state.vte_event(VteEvent::ShellIntegration(
                                    ShellIntegrationEvent::Property {
                                        key: key.to_string(),
                                        value: osc_633_unescape(val),
                                    },
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
            b"133" => {
                let Some(kind) = params.get(1) else {
                    return;
                };
                match *kind {
                    b"A" => self.state.vte_event(VteEvent::ShellIntegration(
                        ShellIntegrationEvent::PromptStart,
                    )),
                    b"B" => self
                        .state
                        .vte_event(VteEvent::ShellIntegration(ShellIntegrationEvent::PromptEnd)),
                    b"C" => self.state.vte_event(VteEvent::ShellIntegration(
                        ShellIntegrationEvent::CommandOutputStart,
                    )),
                    b"D" => {
                        let exit_code = params
                            .get(2)
                            .and_then(|b| std::str::from_utf8(b).ok())
                            .and_then(|s| s.trim().parse::<i32>().ok());
                        self.state.vte_event(VteEvent::ShellIntegration(
                            ShellIntegrationEvent::CommandFinished(exit_code),
                        ));
                    }
                    _ => {}
                }
            }
            b"1337" => {
                let Some(image) = params.last() else {
                    return;
                };

                let Some(image) = image.split(|byte| *byte == b':').next_back() else {
                    return;
                };

                self.state
                    .vte_event(VteEvent::Image(CompactString::from_utf8_lossy(image)));
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        match (intermediates.first(), byte) {
            (None, b'7') => self.state.vte_event(VteEvent::SaveCursorPosition),
            (None, b'8') => self.state.vte_event(VteEvent::RestoreCursorPosition),
            (None, b'D') => self.state.vte_event(VteEvent::Index),
            (None, b'M') => self.state.vte_event(VteEvent::ReverseIndex),
            (None, b'E') => self.state.vte_event(VteEvent::NextLine),
            (Some(b'('), b'0') => self.is_alt_charset = true,
            (Some(b'('), b'B') => self.is_alt_charset = false,
            (Some(b')'), b'0') => self.is_alt_charset = true,
            (Some(b')'), b'B') => self.is_alt_charset = false,
            (None, b'c') => self.state.vte_event(VteEvent::FullReset),
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        let mut flat_params = Vec::new();
        for p in params.iter() {
            for &subp in p {
                flat_params.push(subp);
            }
        }

        let mut iter = flat_params.into_iter();

        match action {
            'A' => self.state.vte_event(VteEvent::MoveUp(next_axis(&mut iter))),
            'B' => self
                .state
                .vte_event(VteEvent::MoveDown(next_axis(&mut iter))),
            'C' => self
                .state
                .vte_event(VteEvent::MoveRight(next_axis(&mut iter))),
            'D' => self
                .state
                .vte_event(VteEvent::MoveLeft(next_axis(&mut iter))),

            'E' => self
                .state
                .vte_event(VteEvent::LineDown(next_axis(&mut iter))),
            'F' => self.state.vte_event(VteEvent::LineUp(next_axis(&mut iter))),

            'G' | '`' => self
                .state
                .vte_event(VteEvent::GotoX(next_axis(&mut iter) - 1)),
            'd' => self.state.vte_event(VteEvent::GotoY(next_axis(&mut iter))),
            'H' | 'f' => self
                .state
                .vte_event(VteEvent::Goto(next_position(&mut iter))),

            'S' => self
                .state
                .vte_event(VteEvent::ScrollUp(next_axis(&mut iter))),
            'T' => self
                .state
                .vte_event(VteEvent::ScrollDown(next_axis(&mut iter))),

            'q' => {
                let n = next(&mut iter).unwrap_or(0);
                if intermediates.first() == Some(&b' ') {
                    self.state.vte_event(VteEvent::SetCursorStyle(n as u32));
                }
            }
            'm' => {
                let p_vec = iter.collect();
                self.sgr_flat(p_vec);
            }
            'n' => {
                if let Some(6) = next(&mut iter) {
                    self.state.vte_event(VteEvent::ReportCursorPosition)
                }
            }

            'J' => match next(&mut iter) {
                Some(0) | None => self.state.vte_event(VteEvent::ClearDown),
                Some(1) => self.state.vte_event(VteEvent::ClearUp),
                Some(2) => self.state.vte_event(VteEvent::ClearAll),
                Some(3) => self.state.vte_event(VteEvent::ClearEverything),
                _ => {}
            },

            'K' => match next(&mut iter) {
                Some(0) | None => self.state.vte_event(VteEvent::ClearRight),
                Some(1) => self.state.vte_event(VteEvent::ClearLeft),
                Some(2) => self.state.vte_event(VteEvent::ClearLine),
                _ => {}
            },
            'L' => self
                .state
                .vte_event(VteEvent::InsertLine(next_axis(&mut iter))),
            'M' => self
                .state
                .vte_event(VteEvent::DeleteLine(next_axis(&mut iter))),
            '@' => self
                .state
                .vte_event(VteEvent::InsertCharacter(next_axis(&mut iter))),
            'P' => self
                .state
                .vte_event(VteEvent::DeleteCharacter(next_axis(&mut iter))),
            'X' => self
                .state
                .vte_event(VteEvent::EraseCharacter(next_axis(&mut iter))),
            'r' => {
                let top = iter.next().map(|v| v as u32);
                let bottom = iter.next().map(|v| v as u32);
                self.state.vte_event(VteEvent::SetMargin { top, bottom });
            }

            'c' => {
                let is_tertiary = intermediates.first() == Some(&b'>');
                if is_tertiary {
                    self.state.vte_event(VteEvent::ReportVersion);
                } else {
                    self.state.vte_event(VteEvent::ReportDeviceAttributes);
                }
            }

            's' => self.state.vte_event(VteEvent::SaveCursorPosition),
            'u' => self.state.vte_event(VteEvent::RestoreCursorPosition),
            'h' | 'l' => {
                let is_set = action == 'h';
                let is_private = intermediates.first() == Some(&b'?');

                if is_private {
                    for param in iter {
                        match param {
                            1000 => {
                                if is_set {
                                    self.state
                                        .vte_event(VteEvent::EnableMouseMode(MouseMode::Normal));
                                } else {
                                    self.state
                                        .vte_event(VteEvent::DisableMouseMode(MouseMode::Normal));
                                }
                            }
                            1002 => {
                                if is_set {
                                    self.state.vte_event(VteEvent::EnableMouseMode(
                                        MouseMode::ButtonMotion,
                                    ));
                                } else {
                                    self.state.vte_event(VteEvent::DisableMouseMode(
                                        MouseMode::ButtonMotion,
                                    ));
                                }
                            }
                            1003 => {
                                if is_set {
                                    self.state
                                        .vte_event(VteEvent::EnableMouseMode(MouseMode::AnyMotion));
                                } else {
                                    self.state.vte_event(VteEvent::DisableMouseMode(
                                        MouseMode::AnyMotion,
                                    ));
                                }
                            }
                            1006 => {
                                if is_set {
                                    self.state
                                        .vte_event(VteEvent::EnableMouseMode(MouseMode::Sgr));
                                } else {
                                    self.state
                                        .vte_event(VteEvent::DisableMouseMode(MouseMode::Sgr));
                                }
                            }
                            1049 => {
                                if is_set {
                                    self.state.vte_event(VteEvent::EnableAlternativeBuffer);
                                } else {
                                    self.state.vte_event(VteEvent::DisableAlternativeBuffer);
                                }
                            }
                            1004 => {
                                if is_set {
                                    self.state.vte_event(VteEvent::EnableFocusReporting);
                                } else {
                                    self.state.vte_event(VteEvent::DisableFocusReporting);
                                }
                            }
                            25 => {
                                if is_set {
                                    self.state.vte_event(VteEvent::ShowCursor);
                                } else {
                                    self.state.vte_event(VteEvent::HideCursor);
                                }
                            }
                            2004 => {
                                if is_set {
                                    self.state.vte_event(VteEvent::EnableBracketedPaste);
                                } else {
                                    self.state.vte_event(VteEvent::DisableBracketedPaste);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn osc_633_unescape(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'\\' => {
                    out.push(b'\\');
                    i += 2;
                    continue;
                }
                b'x' if i + 3 < bytes.len() => {
                    if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 2]), hex_val(bytes[i + 3])) {
                        out.push((hi << 4) | lo);
                        i += 4;
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_osc7_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let slash_idx = rest.find('/')?;
    let raw_path = &rest[slash_idx..];
    Some(percent_decode(raw_path))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn next(iter: &mut impl Iterator<Item = u16>) -> Option<u16> {
    iter.next()
}

fn next_axis(iter: &mut impl Iterator<Item = u16>) -> u32 {
    next(iter).unwrap_or(1).max(1).into()
}

fn next_position(iter: &mut impl Iterator<Item = u16>) -> Position {
    let y = next_axis(iter);
    let x = next_axis(iter);

    Position { x, y }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Collect(Vec<VteEvent>);
    impl VteHandler for Collect {
        fn vte_event(&mut self, event: VteEvent) {
            self.0.push(event);
        }
    }

    #[test]
    fn test_osc_633_unescape() {
        assert_eq!(osc_633_unescape(r"echo hello"), "echo hello");
        assert_eq!(osc_633_unescape(r"cmd1\x3b cmd2"), "cmd1; cmd2");
        assert_eq!(osc_633_unescape(r"C:\\path\\to\\dir"), r"C:\path\to\dir");
        assert_eq!(
            osc_633_unescape(r"echo\x0ahello\x3b world\\n"),
            "echo\nhello; world\\n"
        );
    }

    #[test]
    fn test_osc_633_dispatch() {
        let mut parser = Vte::new(Collect(Vec::new()));
        let seq = concat!(
            "\x1b]633;A\x1b\\",
            "\x1b]633;P;Cwd=/home/theo/src/burn-vllm\x1b\\",
            "\x1b]633;B\x1b\\",
            "\x1b]633;E;cat README.md\\x3b echo ok\x1b\\",
            "\x1b]633;C\x1b\\",
            "hi\n",
            "\x1b]633;D;0\x1b\\",
        );
        parser.process(seq.as_bytes());
        let events = parser.performer.state.0;
        assert!(events.contains(&VteEvent::ShellIntegration(
            ShellIntegrationEvent::PromptStart
        )));
        assert!(events.contains(&VteEvent::ShellIntegration(
            ShellIntegrationEvent::Property {
                key: "Cwd".to_string(),
                value: "/home/theo/src/burn-vllm".to_string(),
            }
        )));
        assert!(events.contains(&VteEvent::ShellIntegration(
            ShellIntegrationEvent::PromptEnd
        )));
        assert!(events.contains(&VteEvent::ShellIntegration(
            ShellIntegrationEvent::CommandLine("cat README.md; echo ok".to_string())
        )));
        assert!(events.contains(&VteEvent::ShellIntegration(
            ShellIntegrationEvent::CommandOutputStart
        )));
        assert!(events.contains(&VteEvent::LineFeed));
        assert!(events.contains(&VteEvent::ShellIntegration(
            ShellIntegrationEvent::CommandFinished(Some(0))
        )));
    }
}

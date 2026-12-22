//! Maps to: CC `vim/types.ts`.
//!
//! ```text
//!                              VimState
//!   ┌──────────────────────────────┬──────────────────────────────────────┐
//!   │  INSERT                      │  NORMAL                              │
//!   │  (tracks insertedText)       │  (CommandState machine)              │
//!   │                              │                                      │
//!   │                              │  idle ──┬─[d/c/y]──► operator        │
//!   │                              │         ├─[1-9]────► count           │
//!   │                              │         ├─[fFtT]───► find            │
//!   │                              │         ├─[g]──────► g               │
//!   │                              │         ├─[r]──────► replace         │
//!   │                              │         └─[><]─────► indent          │
//!   │                              │                                      │
//!   │                              │  operator ─┬─[motion]──► execute     │
//!   │                              │            ├─[0-9]────► operatorCount│
//!   │                              │            ├─[ia]─────► operatorTextObj
//!   │                              │            └─[fFtT]───► operatorFind │
//!   └──────────────────────────────┴──────────────────────────────────────┘
//! ```

use crate::types::text_input_types::VimMode;

/// Maps to: CC `Operator` (`:33`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operator {
    Delete,
    Change,
    Yank,
}

impl Operator {
    /// `op[0]`: the key that, pressed again, takes the whole line.
    pub fn key(self) -> &'static str {
        match self {
            Self::Delete => "d",
            Self::Change => "c",
            Self::Yank => "y",
        }
    }
}

/// Maps to: CC `FindType` (`:35`): `f`, `F`, `t` and `T`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindType {
    Forward,
    Backward,
    ForwardTill,
    BackwardTill,
}

/// Maps to: CC `TextObjScope` (`:37`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextObjScope {
    Inner,
    Around,
}

/// `'>' | '<'`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndentDirection {
    Right,
    Left,
}

/// `'above' | 'below'`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenLineDirection {
    Above,
    Below,
}

/// Maps to: CC `VimState` (`:49-51`), with `createInitialVimState`
/// (`:188-190`) as its default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VimState {
    /// The text typed since INSERT began, for dot-repeat.
    Insert { inserted_text: String },
    /// The command being typed.
    Normal { command: CommandState },
}

impl VimState {
    pub fn mode(&self) -> VimMode {
        match self {
            Self::Insert { .. } => VimMode::Insert,
            Self::Normal { .. } => VimMode::Normal,
        }
    }

    /// The state a mode begins in: no text typed, no command.
    pub fn at_start_of(mode: VimMode) -> Self {
        match mode {
            VimMode::Insert => Self::Insert {
                inserted_text: String::new(),
            },
            VimMode::Normal => Self::Normal {
                command: CommandState::Idle,
            },
        }
    }
}

impl Default for VimState {
    fn default() -> Self {
        Self::at_start_of(VimMode::Insert)
    }
}

/// Maps to: CC `CommandState` (`:59-75`): what NORMAL mode waits for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CommandState {
    #[default]
    Idle,
    Count {
        digits: String,
    },
    Operator {
        op: Operator,
        count: usize,
    },
    OperatorCount {
        op: Operator,
        count: usize,
        digits: String,
    },
    OperatorFind {
        op: Operator,
        count: usize,
        find: FindType,
    },
    OperatorTextObj {
        op: Operator,
        count: usize,
        scope: TextObjScope,
    },
    Find {
        find: FindType,
        count: usize,
    },
    G {
        count: usize,
    },
    OperatorG {
        op: Operator,
        count: usize,
    },
    Replace {
        count: usize,
    },
    Indent {
        dir: IndentDirection,
        count: usize,
    },
}

/// Maps to: CC `PersistentState` (`:81-86`), with
/// `createInitialPersistentState` (`:192-199`) as its default. CC's
/// `registerIsLinewise` is written and never read, and is left out: a paste
/// takes a register that ends in a newline for lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PersistentState {
    pub last_change: Option<RecordedChange>,
    pub last_find: Option<(FindType, String)>,
    pub register: String,
}

/// Maps to: CC `RecordedChange` (`:92-119`): what `.` repeats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordedChange {
    Insert {
        text: String,
    },
    Operator {
        op: Operator,
        motion: String,
        count: usize,
    },
    OperatorTextObj {
        op: Operator,
        obj_type: String,
        scope: TextObjScope,
        count: usize,
    },
    OperatorFind {
        op: Operator,
        find: FindType,
        character: String,
        count: usize,
    },
    Replace {
        character: String,
        count: usize,
    },
    X {
        count: usize,
    },
    ToggleCase {
        count: usize,
    },
    Indent {
        dir: IndentDirection,
        count: usize,
    },
    OpenLine {
        direction: OpenLineDirection,
    },
    Join {
        count: usize,
    },
}

/// Maps to: CC `OPERATORS` and `isOperatorKey` (`:125-133`).
pub fn operator_for_key(key: &str) -> Option<Operator> {
    match key {
        "d" => Some(Operator::Delete),
        "c" => Some(Operator::Change),
        "y" => Some(Operator::Yank),
        _ => None,
    }
}

/// Maps to: CC `SIMPLE_MOTIONS` (`:135-149`).
pub fn is_simple_motion(key: &str) -> bool {
    matches!(
        key,
        "h" | "l" | "j" | "k" | "w" | "b" | "e" | "W" | "B" | "E" | "0" | "^" | "$"
    )
}

/// Maps to: CC `FIND_KEYS` (`:151`).
pub fn find_type_for_key(key: &str) -> Option<FindType> {
    match key {
        "f" => Some(FindType::Forward),
        "F" => Some(FindType::Backward),
        "t" => Some(FindType::ForwardTill),
        "T" => Some(FindType::BackwardTill),
        _ => None,
    }
}

/// Maps to: CC `TEXT_OBJ_SCOPES` and `isTextObjScopeKey` (`:153-162`).
pub fn text_obj_scope_for_key(key: &str) -> Option<TextObjScope> {
    match key {
        "i" => Some(TextObjScope::Inner),
        "a" => Some(TextObjScope::Around),
        _ => None,
    }
}

/// Maps to: CC `TEXT_OBJ_TYPES` (`:164-180`).
pub fn is_text_obj_type(key: &str) -> bool {
    matches!(
        key,
        "w" | "W" | "\"" | "'" | "`" | "(" | ")" | "b" | "[" | "]" | "{" | "}" | "B" | "<" | ">"
    )
}

/// Maps to: CC `MAX_VIM_COUNT` (`:182`).
pub const MAX_VIM_COUNT: usize = 10_000;

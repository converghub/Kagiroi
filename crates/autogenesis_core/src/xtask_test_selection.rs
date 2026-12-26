//! Default-target xtask selection after the literal Cargo package selector.
//! A joined selector already names xtask. A separate selector still needs
//! the package name. In both forms only one optional name filter is covered.

pub(crate) enum Argument {
    End,
    Xtask,
    Filter,
    Other,
}

pub(crate) enum Selection {
    Full,
    FirstFilter,
    SecondFilter,
    Unsupported,
}

pub(crate) fn default_selection(
    joined_package: bool,
    first: Argument,
    second: Argument,
    more: bool,
) -> Selection {
    if more {
        return Selection::Unsupported;
    }
    match (joined_package, first, second) {
        (true, Argument::End, Argument::End) | (false, Argument::Xtask, Argument::End) => {
            Selection::Full
        }
        (true, Argument::Xtask | Argument::Filter, Argument::End) => Selection::FirstFilter,
        (false, Argument::Xtask, Argument::Xtask | Argument::Filter) => Selection::SecondFilter,
        _ => Selection::Unsupported,
    }
}

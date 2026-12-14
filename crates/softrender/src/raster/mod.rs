/// Turns three run-time `bool`s into const generics: expands to a call of
/// `$f::<prefix.., A, B, C>(args..)` chosen by `match`, so each of the eight variants is compiled separately
/// (the hot loops then contain no per-pixel branches on these flags). Replaces the `constify` proc-macro.
macro_rules! constify_bools {
    ($f:ident, [$($prefix:tt)*], ($a:expr, $b:expr, $c:expr), ($($arg:expr),* $(,)?)) => {
        match ($a, $b, $c) {
            (false, false, false) => $f::<$($prefix)* false, false, false>($($arg),*),
            (false, false, true) => $f::<$($prefix)* false, false, true>($($arg),*),
            (false, true, false) => $f::<$($prefix)* false, true, false>($($arg),*),
            (false, true, true) => $f::<$($prefix)* false, true, true>($($arg),*),
            (true, false, false) => $f::<$($prefix)* true, false, false>($($arg),*),
            (true, false, true) => $f::<$($prefix)* true, false, true>($($arg),*),
            (true, true, false) => $f::<$($prefix)* true, true, false>($($arg),*),
            (true, true, true) => $f::<$($prefix)* true, true, true>($($arg),*),
        }
    };
}

pub(crate) mod bary;
pub(crate) mod rect;
pub(crate) mod span;
pub(crate) mod tri;

/*
 * MIT License
 *
 * Copyright (c) 2026 Roberto Leinardi
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */

//! The rust-common crates are a git dependency pinned by tag, one line per crate under the root
//! `[workspace.dependencies]`, and nothing in cargo checks that the lines agree: a tag-only bump
//! fails to resolve against the old `version`, and a missed line mixes two checkouts. The check is
//! `repo_meta::git_pins`'s, which holds its negative controls.

use repo_meta::git_pins::{RUST_COMMON_URL, root_git_pins};
use repo_meta::report;

/// Every rust-common dependency in the root `Cargo.toml` has a `tag` of the form `vX.Y.Z` and a
/// `version` equal to its `X.Y`, all the lines share one tag, and there is at least one line
/// (`repo_meta::git_pins::root_git_pins`).
#[test]
fn the_rust_common_pins_agree() {
    let problems = root_git_pins(&meta::repo(), RUST_COMMON_URL);
    assert!(problems.is_empty(), "{}", report(&problems));
}

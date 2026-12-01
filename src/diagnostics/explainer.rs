//! Local notes for the E0xxx codes that most often stall an agent, in the order a
//! senior would try them.
//!
//! `rustc --explain` complements this in [`crate::tools::explain`]. The base covers
//! the case where the compiler is not on `PATH`, and it says what *not* to do.

use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ErrorKnowledge {
    pub code: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub causes: &'static [&'static str],
    pub idiomatic_fixes: &'static [&'static str],
    pub avoid: &'static [&'static str],
}

const KNOWLEDGE: &[ErrorKnowledge] = &[
    ErrorKnowledge {
        code: "E0382",
        title: "use of a moved value",
        summary: "The value has one owner. An earlier use took ownership, so the later use sees an empty binding.",
        causes: &[
            "A non-Copy type (String, Vec, another struct) was moved into a function, another binding, or a field.",
            "A later use still needed the value, but the consuming use came first.",
            "A loop moves the value on the first iteration.",
        ],
        idiomatic_fixes: &[
            "Reorder so the use that consumes the value comes last.",
            "Where ownership is not required, take or pass `&T` / `&mut T`.",
            "If both sides need the contents at once, clone only the use that cannot borrow. Measure before cloning in a loop.",
            "Genuine shared ownership wants `Rc<T>` (one thread) or `Arc<T>` (across tasks). Shared mutation goes inside (`RefCell`/`Mutex`), not in `unsafe`.",
        ],
        avoid: &[
            "`clone()` at the start of every function.",
            "`unsafe` to read memory that was already moved.",
            "Marking the type `Copy` just to silence the error, when the copy is expensive or the type is not trivial.",
        ],
    },
    ErrorKnowledge {
        code: "E0384",
        title: "assignment to an immutable binding",
        summary: "The binding was declared without `mut`. The second write is a new owner, not an update.",
        causes: &[
            "`let x = ...` followed by `x = ...` or `x.push(...)` when `x` is not `mut`.",
            "Confusing mutability of the binding with mutability of the value behind a reference.",
        ],
        idiomatic_fixes: &[
            "If the binding must change, use `let mut`.",
            "If only the contents behind a reference change, the binding can stay immutable and the reference is `&mut`.",
            "Prefer building the value in one pass (iterator, `map`, builder) instead of reassigning.",
        ],
        avoid: &["`Cell`/`RefCell` only to avoid a `mut` on a local binding."],
    },
    ErrorKnowledge {
        code: "E0499",
        title: "two live mutable borrows",
        summary: "An `&mut` is already active. A second `&mut` of the same value overlaps that borrow.",
        causes: &[
            "Two `&mut` variables live at the same time, including in a `match` or a call with two arguments.",
            "A mutable borrow stored in a binding outlives the next call.",
            "Iterating with `iter_mut` while borrowing the collection again.",
        ],
        idiomatic_fixes: &[
            "Shorten the scope: take the `&mut` inside a `{ }` block and finish using it before the next borrow.",
            "Separate the phases: finish the reads, then do one write.",
            "On a collection, use indexes (`split_at_mut`, `get_disjoint_mut`) instead of two loose `&mut`s.",
            "If the design really shares mutation across tasks, use `Mutex`/`RwLock`. On one thread, restructure before reaching for `RefCell`.",
        ],
        avoid: &[
            "Cloning the whole collection so the original can be mutated.",
            "`unsafe` with two mutable pointers to the same place.",
        ],
    },
    ErrorKnowledge {
        code: "E0502",
        title: "mutable borrow conflicts with an immutable one",
        summary: "An `&T` is still live. While it lives, `&mut T` of the same value cannot be created.",
        causes: &[
            "An immutable reference binding is still in scope when the write starts.",
            "The borrow comes from a field, and the next use wants `&mut` of the whole struct (or the reverse).",
            "An immutable iterator has not been dropped yet.",
        ],
        idiomatic_fixes: &[
            "End the read before the write. A block `{ let r = &value; ... }` is enough in most cases.",
            "Copy out the scalar you need (`let n = item.id;`) and drop the reference.",
            "Once a field is borrowed, do not borrow the whole struct at the same time. Pass only `&self.field` / `&mut self.field`.",
            "`split_at_mut`, or methods that hand out disjoint references, when the write and the read are different parts.",
        ],
        avoid: &[
            "`clone` of the whole structure to dodge the conflict.",
            "Interior mutability (`RefCell`) in single-threaded code whose only problem is a scope that is too long.",
        ],
    },
    ErrorKnowledge {
        code: "E0503",
        title: "use of a value that is already mutably borrowed",
        summary: "The `&mut` is still live, so the owner cannot be read or moved.",
        causes: &[
            "The same pattern as E0499/E0502, seen from the owner's side rather than from the second borrow.",
        ],
        idiomatic_fixes: &[
            "Finish the `&mut` before using the owner again.",
            "Compute what you need from the `&mut` and do not go back to the owner while the reference exists.",
        ],
        avoid: &["`clone` at the start of the function just to have a free copy."],
    },
    ErrorKnowledge {
        code: "E0505",
        title: "cannot move out of a borrowed value",
        summary: "Something still holds a reference. Moving would invalidate that borrow.",
        causes: &[
            "A local `&` or `&mut` is still in scope at the `return`, at the consuming call, or at `spawn`.",
        ],
        idiomatic_fixes: &[
            "Drop the borrow explicitly: limit it to a block before the move.",
            "In async, do not hold a local `&` across `.await` if the value must move into the task. Move the owner (`String`, `Arc`) into the task.",
        ],
        avoid: &["Forcing `'static` with `Box::leak`."],
    },
    ErrorKnowledge {
        code: "E0506",
        title: "assignment to a borrowed value",
        summary: "The owner cannot be replaced while a reference to it (or to a field) is live.",
        causes: &["`let r = &item.field; item = new_item;`, or the same pattern with `self`."],
        idiomatic_fixes: &[
            "Copy out what the reference needed to deliver, then assign.",
            "Build the new value without reading the old one at the same time, or use `std::mem::replace` when a swap is the actual design.",
        ],
        avoid: &["`unsafe` to overwrite an object that is still borrowed."],
    },
    ErrorKnowledge {
        code: "E0507",
        title: "cannot move out of borrowed content",
        summary: "The contents sit behind `&`/`&mut` (or a `MutexGuard`/field). Moving them out would leave the owner invalid.",
        causes: &[
            "`*reference` on a type that is not Copy.",
            "Taking a field out of `&self` by value.",
            "A forgotten `Option::take`: the code tries to move `self.field` while `self` is borrowed.",
        ],
        idiomatic_fixes: &[
            "Borrow the contents (`&*reference` or `&reference.field`) if the caller does not need ownership.",
            "To take a value out of an `Option` inside `&mut self`, use `self.field.take()`.",
            "Clone only when the type is cheap or the API behind the reference does not give ownership. Prefer changing the API to return the owner.",
        ],
        avoid: &[
            "`std::ptr::read` / `unsafe` to pull the value out.",
            "Reflexive clones of large `Vec`/`String` values.",
        ],
    },
    ErrorKnowledge {
        code: "E0596",
        title: "cannot borrow as mutable",
        summary: "The binding or the source reference is immutable, and the operation needs `&mut`.",
        causes: &[
            "Calling an `&mut self` method on a `let` binding without `mut`, or from `&self`.",
            "The value is behind `&` (for example an item of `&[T]`).",
        ],
        idiomatic_fixes: &[
            "Declare `let mut` when the local owner needs to change.",
            "If the function received `&self` and must change internal state, the method should be `&mut self`. Do not paper over that with `RefCell` when the mutation is exclusive and synchronous.",
            "To change an item, iterate with `iter_mut` or index the mutable collection.",
        ],
        avoid: &["`RefCell` on every struct to avoid deciding `&self` versus `&mut self`."],
    },
    ErrorKnowledge {
        code: "E0597",
        title: "borrowed value does not live long enough",
        summary: "The reference points at something that dies before the use: a local, a temporary, or a loop iteration.",
        causes: &[
            "Returning `&local`, or storing that reference in a longer-lived struct.",
            "Storing a reference to an item of a local `Vec` and using it outside that scope.",
            "`.await` between the borrow and the owner that is about to be dropped.",
        ],
        idiomatic_fixes: &[
            "Return an owner (`String`, `Vec`, struct) instead of a reference when the data is created in the function.",
            "If the data already has an owner outside, tie the lifetime: `fn f<'a>(input: &'a str) -> &'a str`.",
            "In a loop, do not keep a reference from the previous iteration. Keep an index, an id, or a cloned value when it is small (`u32`, `&'static str`).",
            "On a struct, a reference field needs a named lifetime, and the owner must be another field or an external argument. The two cannot be the same self without a self-reference crate (`ouroboros`), and that is the last resort, not the first.",
        ],
        avoid: &[
            "`Box::leak` to manufacture `'static`.",
            "`'static` on everything.",
            "Cloning the world to avoid naming a lifetime.",
        ],
    },
    ErrorKnowledge {
        code: "E0515",
        title: "cannot return a reference to a temporary",
        summary: "The referenced value is created in the return expression itself and dies at the end of the function.",
        causes: &[
            "`return &String::from(...)`, `&vec[0]` with a local `Vec`, or `&format!(...)`.",
            "A method returns `&str` pointing at a temporary `String`.",
        ],
        idiomatic_fixes: &[
            "Return the owner: `String` instead of `&str`, `Vec<T>` instead of `&[T]`.",
            "If the function only observes an argument, return a slice of that argument with its lifetime.",
            "`Cow<'_, str>` when the result is sometimes borrowed and sometimes allocated.",
        ],
        avoid: &["Leaking the temporary with `leak` to return `&'static`."],
    },
    ErrorKnowledge {
        code: "E0716",
        title: "temporary dropped while still borrowed",
        summary: "The reference was created from a temporary. The temporary does not live until the next statement.",
        causes: &[
            "`let r = &mutex.lock().unwrap().field;` — the guard is a temporary.",
            "`let r = &compute().name;` when `compute()` returns an owner.",
        ],
        idiomatic_fixes: &[
            "Name the owner: `let guard = mutex.lock().unwrap(); let r = &guard.field;`.",
            "`let value = compute(); use(&value.name);`.",
            "In `match`/`if`, the owner must be a binding that covers the use of the reference.",
        ],
        avoid: &["Cloning `.field` before trying to name the temporary. Naming is free."],
    },
    ErrorKnowledge {
        code: "E0106",
        title: "missing lifetime specifier",
        summary: "A signature contains a reference and the compiler will not invent the relationship between them.",
        causes: &[
            "A struct field `&T` with no lifetime parameter.",
            "A function with an output `&T` and more than one input `&`, or an `&mut`, and no explicit lifetime.",
        ],
        idiomatic_fixes: &[
            "Struct: `struct Item<'a> { name: &'a str }`. Whoever builds `Item` must keep the owner alive.",
            "A function with a single borrowed input: elision already ties the output to it. With two inputs, name it: `fn f<'a>(a: &'a str, b: &str) -> &'a str`.",
            "If the struct owns the text, store `String`, not `&str`.",
        ],
        avoid: &[
            "`&'static` as the default.",
            "A lifetime on every argument when elision already said the right thing.",
        ],
    },
    ErrorKnowledge {
        code: "E0621",
        title: "explicit lifetime does not match the body",
        summary: "The signature promises a lifetime that the body does not deliver, or delivers a shorter one.",
        causes: &[
            "The return points at a different input from the one the named lifetime indicates.",
        ],
        idiomatic_fixes: &[
            "Point the output lifetime at the input that is actually borrowed.",
            "If either input can be the source, unify them: `fn f<'a>(a: &'a str, b: &'a str) -> &'a str`.",
        ],
        avoid: &["Casting a lifetime with `unsafe`."],
    },
    ErrorKnowledge {
        code: "E0495",
        title: "the compiler cannot infer a lifetime",
        summary: "More than one source could produce the reference, and no signature disambiguates them.",
        causes: &[
            "A closure or generic function returning a reference, with several borrowed inputs.",
        ],
        idiomatic_fixes: &[
            "Annotate the lifetime on the closure, or break the expression into named bindings.",
            "Give the `fn` an explicit signature instead of letting inference cross several links.",
        ],
        avoid: &["`'static` annotations used to force inference."],
    },
    ErrorKnowledge {
        code: "E0308",
        title: "mismatched types",
        summary: "The produced value is not the type the position expects. This is not an ownership problem until the type is right.",
        causes: &[
            "A forgotten `Option`/`Result`, or the reverse: a bare value where `Some` belongs.",
            "A reference where an owner is expected (`&String` vs `String`), or the reverse.",
            "An integer of the wrong width, `()` in place of a value, or `if` branches of different types.",
        ],
        idiomatic_fixes: &[
            "Read `expected` and `found` on the diagnostic before touching ownership.",
            "Adjust with `Some`/`Ok`, `as` only between numbers, and `&`/`*`/`to_string`/`to_owned` according to the side the API asks for.",
            "If the two branches diverge, make both produce the same type. `Option` in the return is better than a sentinel.",
        ],
        avoid: &[
            "`as` between pointers or between non-numeric types.",
            "`.clone()` in the hope that it converts the type.",
        ],
    },
    ErrorKnowledge {
        code: "E0277",
        title: "trait bound not satisfied",
        summary: "The type does not implement the trait that the function, operator, or generic bound requires.",
        causes: &[
            "`?` on an error that does not convert into the function's error (`From` is missing).",
            "A type behind `.await` that is not `Send`.",
            "Comparison, addition, or `collect` without the trait (`PartialEq`, `Add`, `FromIterator`).",
            "The trait is implemented for `T` but the value is `&T`, or the reverse.",
        ],
        idiomatic_fixes: &[
            "Read which trait is missing and on which type. Implement it on your type, or map the error with `.map_err(...)`.",
            "For `Send`: switch `Rc`/`RefCell` to `Arc`/`Mutex` when the value crosses `.await` or `spawn`.",
            "Call the method on the right type (`&*value`, `value.as_str()`) instead of loosening the bound.",
        ],
        avoid: &[
            "`.unwrap()` to avoid implementing `From` for the error.",
            "A `+ 'static + Clone` bound on everything so the trait check passes.",
        ],
    },
    ErrorKnowledge {
        code: "E0282",
        title: "type annotations needed",
        summary: "The compiler has no concrete type for a binding, a `collect`, or a closure.",
        causes: &[
            "`let x = Default::default();` or `Vec::new()` with no later use that fixes the type.",
            "`iter.collect()` with no destination type.",
            "A closure passed to a generic function whose argument is not annotated.",
        ],
        idiomatic_fixes: &[
            "Annotate the binding: `let items: Vec<Item> = iter.collect();`.",
            "Turbofish on the method: `iter.collect::<Vec<_>>()`.",
            "Annotate only the closure argument the compiler could not infer, not the whole function.",
        ],
        avoid: &[
            "A concrete type in the middle of a chain only to silence inference, when the destination could have carried the annotation.",
        ],
    },
    ErrorKnowledge {
        code: "E0425",
        title: "cannot find value",
        summary: "The value, function, or variable is not in this scope.",
        causes: &[
            "A typo, a binding declared in another block, or a private item from another module.",
            "A missing `use`.",
            "The name exists only as a type and is being used as a value (or the reverse).",
        ],
        idiomatic_fixes: &[
            "Check the scope and the module. `use crate::...` instead of an invented absolute path.",
            "If it is both a type and a value (unit enum, tuple struct), the `use` has to reach the right item.",
            "Macro: import it with `use` at the crate root (`#[macro_use]` is not the modern path) or call it by path: `macrolib::macro_name!`.",
        ],
        avoid: &["`pub use` of everything in `lib.rs` just so the name shows up."],
    },
    ErrorKnowledge {
        code: "E0432",
        title: "unresolved import",
        summary: "The `use` path does not exist, the crate is not a dependency, or the feature is off.",
        causes: &[
            "A crate missing from `Cargo.toml`, a hyphen versus an underscore in the name, or a feature that is not enabled.",
            "A private item, a rename, or a module that was never declared with `mod`.",
        ],
        idiomatic_fixes: &[
            "Check `Cargo.toml` and the real crate name (`serde_json`, not `serde-json`) in the `use`.",
            "Declare the module (`mod foo;`) before importing it.",
            "Feature: enable it in `Cargo.toml` instead of `#[allow]` on the import.",
        ],
        avoid: &[
            "A new dependency before checking whether the item is already in the prelude or in std.",
        ],
    },
    ErrorKnowledge {
        code: "E0433",
        title: "cannot find crate or module in this path",
        summary: "A segment of `a::b::c` does not exist from here.",
        causes: &[
            "The crate is not linked, the module is not declared, or `self::`/`crate::` is used in the wrong place.",
        ],
        idiomatic_fixes: &[
            "From the bin or lib, internal paths start at `crate::`. From a submodule, `super::` goes up one level.",
            "An external crate must be in `[dependencies]` and imported by its normalized name.",
        ],
        avoid: &["`include!` to paste the file into the current module."],
    },
    ErrorKnowledge {
        code: "E0599",
        title: "no method found",
        summary: "The method does not exist on this type, or it exists but the trait that defines it is not in scope.",
        causes: &[
            "The trait is not imported (`use std::io::Write` for `.write_all()`).",
            "The wrong receiver: `&self` versus a value, or `Option<T>` without `.as_ref()`.",
            "The method is behind a feature or another crate.",
        ],
        idiomatic_fixes: &[
            "Import the trait. The rustc diagnostic usually names it.",
            "Look at the real receiver type on the span. It is often `Option`/`Result`/`&T`, and the method is on `T`.",
            "Do not implement the trait again if it already exists: import it.",
        ],
        avoid: &["A free function duplicated next to the type because the trait was not imported."],
    },
    ErrorKnowledge {
        code: "E0061",
        title: "wrong number of arguments",
        summary: "The call does not match the function's current signature.",
        causes: &[
            "The signature changed, a method was confused with an associated function, or an extra trailing-closure argument.",
        ],
        idiomatic_fixes: &[
            "Open the signature and align the call. Do not invent a default parameter: Rust does not have them.",
            "If there is a trailing closure, it is an argument. Count it.",
        ],
        avoid: &["A wrapper that ignores arguments just so the call compiles."],
    },
    ErrorKnowledge {
        code: "E0063",
        title: "missing fields in a struct literal",
        summary: "The struct literal did not fill every field and did not use `..base`.",
        causes: &["A new field on the struct, or an incomplete literal."],
        idiomatic_fixes: &[
            "Fill the field. If the value already exists on another instance, `..base` copies the rest (it moves, if the field is not Copy).",
            "`..Default::default()` only when `Default` produces a valid domain value, not to hide a forgotten field.",
        ],
        avoid: &["`Default` on a domain type only so the literal compiles."],
    },
    ErrorKnowledge {
        code: "E0609",
        title: "no field on this type",
        summary: "The field is not on this type. Almost always the type on the left is not the one you think.",
        causes: &[
            "A typo in the field name.",
            "The value is `Option<T>`, `Result`, or a reference, and the field is on `T`.",
        ],
        idiomatic_fixes: &[
            "Check the type on the span. Enter the `Option` with `as_ref`/`ok`/`?` before the field.",
            "After a rename, follow the field that the definition has now, not the name you remember.",
        ],
        avoid: &["Making every field of another type `pub` so the access goes through."],
    },
    ErrorKnowledge {
        code: "E0422",
        title: "cannot find struct, variant, or union",
        summary: "The name in the literal or pattern is not in scope as a type.",
        causes: &[
            "A missing `use` of the variant (`use Kind::Ready`), or the enum lives in another module.",
        ],
        idiomatic_fixes: &[
            "Import the variant or qualify it: `Kind::Ready`.",
            "Patterns use the same path. `use` of the enum does not import the variants by itself if you qualify them wrong.",
        ],
        avoid: &["Rebuilding the enum locally with the same names."],
    },
];

pub fn lookup(code: &str) -> Option<&'static ErrorKnowledge> {
    let code = normalize_code(code)?;
    KNOWLEDGE.iter().find(|entry| entry.code == code)
}

pub fn explain_locally(code: &str) -> Option<ErrorKnowledge> {
    lookup(code).copied()
}

/// Accepts `E0382`, `e0382`, and `0382`. Returns `None` when it is not an error code.
pub fn normalize_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix('E')
        .or_else(|| trimmed.strip_prefix('e'))
        .unwrap_or(trimmed);
    if digits.len() != 4 || !digits.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    Some(format!("E{digits}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_orders_move_fixes_with_borrow_before_clone() {
        assert_eq!(normalize_code("e0382").as_deref(), Some("E0382"));
        assert_eq!(normalize_code("0382").as_deref(), Some("E0382"));
        assert!(normalize_code("clippy::foo").is_none());
        let entry = lookup("E0382").unwrap();
        assert!(
            entry.idiomatic_fixes[0].contains("last")
                || entry.idiomatic_fixes[0].contains("Reorder")
        );
        let clone_at = entry
            .idiomatic_fixes
            .iter()
            .position(|fix| fix.to_ascii_lowercase().contains("clone"))
            .unwrap();
        assert!(clone_at >= 2);
        assert!(entry.avoid.iter().any(|item| item.contains("unsafe")));
    }

    #[test]
    fn lifetime_entry_rejects_leak_as_first_choice() {
        let entry = lookup("E0597").unwrap();
        assert!(entry.idiomatic_fixes[0].contains("owner"));
        assert!(entry.avoid.iter().any(|item| item.contains("leak")));
    }
}

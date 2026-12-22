# rok: libraries that read an `f"…"`, such as SQL and HTML

How a library can take `f"…"` as its own language, check it while the program compiles, and pay nothing for that while it runs.
Nothing here is built. The standard library gets no SQL and no HTML; it gets what a library needs to offer them.

## Decided

By the owner, 2026-12-22:

1. **No new syntax: the type decides.** `f"…"` becomes a `String` where text is wanted. Where a parameter has a library's type, that type gets the
   fixed parts and the values apart, and they are never joined into one text.
2. **SQL and HTML are for libraries,** and so is how SQL is checked. rok gives them the means.
3. **While compiling, a library may check the fixed text, prepare a result and generate rok code,** new types and functions included.
4. **It reads only files that the program names,** in the code or in `rok.toml`.
5. **What it generates has no name of its own.** Only a name written by the caller names it, as for macros ([macros.md](macros.md)).

```rok
let id = 5;
for user in db.query(f"select name, age from users where id = {id}")? {
    print(user.name);                           // `user` has a type without a name, with the fields the library made
}

let text = f"select name from users where id = {id}";
db.query(text)?;                                // error: `query` takes `Sql`, and this is a `String`
```

The second call is why this is safe: a value can only get into an `Sql` as a value. It rests on the library as well. One that offers a function from
`String` to `Sql` opens that door, and a reader sees the function's name at the call.

## Proposed

Everything from here on is *ours*, names included.

### What the library writes

```rok
trait FromParts {
    type Ready;                                                       // a value that a constant can hold
    fn prepare(text: &Parts) -> Self.Ready throws PartsError;         // runs while compiling
}
```

- **`Parts`** has the fixed parts, the type of each value, and the content of the files that the program named for this library. It has no values:
  they don't exist yet.
- **`PartsError`** has a place in the fixed text and a message. rok shows it at that place in the source, as any other error, with a code of its own.
- **`Ready`** goes into the program as constant data ([comptime.md](comptime.md)). For SQL it may be the statement with `$1` in place of the first value;
  for HTML the pieces between the values, and how each value is escaped: as text, in an attribute or in a link.
- **While the program runs,** the function gets a reference to `Ready` and the values, lent until the call returns, as for `print`
  ([memory.md](memory.md)). So there is no parsing and no joined text, and nothing is allocated for the call itself.

### When it runs

`prepare` is a query, like a call in a constant. Its key is the hash of `prepare` and what it calls, the fixed parts, the types of the values, and the named files that it read.

- An unchanged text costs one lookup, also after an edit elsewhere in the function.
- A changed file runs again only the texts whose `prepare` read it. If the result is the same, nothing after it runs.
- The same limits hold as for constants: steps, memory and depth.
- It has no capabilities: no network, no database, no clock. So a build gives the same result on every machine and offline. A tool that asks a
  database for its tables runs before the build and writes a file, which the program then names.

### What it generates

**A type in the result is the hard part.** The type of `db.query(…)` depends on the text, so the body that makes the call can be checked only after `prepare`
has run. Therefore:

- The checker first finds the types of the values, then asks for `prepare`, then goes on. `prepare` may not depend on the function that is
  being checked: that is a circle, and an error that names it.
- Signatures don't wait for it. A signature can hold such a type only through a name that the caller wrote, so all names of a file are known from its text, and
  other functions are checked in parallel as before.
- Generated code is shown by `rok expand`, formatted, and the debugger can step into it.

### Files

The program names a file relative to its project, and which library gets it. The content is an input of the build, hashed. A path that leaves the
project, also through a symlink, is an error. A library can't name a file by itself, so adding one never gives it a look at the project.

## Open

- **Texts over several lines.** An `f"…"` ends on its line today. SQL and HTML both need more.
- **Braces.** `{{` for each brace is a burden in CSS and JavaScript inside HTML.
- **How a caller names a generated type,** and how a file is named in the code and in `rok.toml`.
- **Secrets.** A `secret` in an `f"…"` is an error. A library's type may want to take one as a value, for example a password's hash in a query.
- **Lists of values,** as in `where id in {ids}`, and optional parts of a query: whether `prepare` sees them as one text or as several.
- **How generated code is made:** from quoted syntax with `$`, as in a macro's template, or from values that describe a type.
- **What the editor shows** inside such a text: the library knows its language, and rok's language server could ask it.

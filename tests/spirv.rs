//! The SPIR-V writer, validator and text form on whole modules. `tests/fixtures/spirv/` holds each kernel's text, and
//! what `spirv-val` said of the same bytes, so a changed module fails until somebody asks it again: docs/spirv.md.

mod kernels;

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use rok::codegen::spirv::{
    Access, BuiltIn, Capability, Error, Fence, FloatRule, Function, FunctionId, Module, Num, Op, Spirv, Step, Value, text, validate,
};
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/spirv").join(name)
}

fn module(name: &str) -> Spirv {
    if name == "limits" {
        return largest();
    }
    let (_, write) = kernels::ALL.iter().find(|kernel| kernel.0 == name).expect("a kernel");
    write().expect("a module")
}

/// Writes what was got beside the build, so that a wanted change can be copied over the fixture.
fn assert_same(name: &str, got: &str) {
    let want = fs::read_to_string(fixture(name)).unwrap_or_default();
    let new = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::write(&new, got).expect("write what was got");
    assert!(got == want, "{name} differs from {}", new.display());
}

#[test]
fn each_kernel_is_valid_and_reads_as_its_text() {
    for (name, write) in kernels::ALL {
        let module = write().expect(name);
        assert_eq!(validate(&module.words), Ok(()), "{name}");
        assert_eq!(write().expect(name), module, "the same calls give the same bytes");
        assert_same(&format!("{name}.txt"), &text(&module.words).expect(name));
    }
}

#[test]
fn a_module_declares_only_what_it_uses() {
    let count = |name: &str, what: &str| text(&module(name).words).expect("text").lines().filter(|line| line.starts_with(what)).count();
    assert_eq!(count("find", "OpCapability"), 1);
    assert_eq!(count("rest", "OpCapability"), kernels::REST_NEEDS.len() + 1);
    assert_eq!(count("rest", "OpExtension"), 2);
}

#[test]
fn marks_are_where_their_code_starts() {
    let add = module("add");
    assert_eq!(add.marks.iter().map(|mark| mark.source).collect::<Vec<_>>(), [10, 20]);
    let ops = add.marks.iter().map(|mark| add.words[mark.code as usize / 4] & 0xffff);
    assert_eq!(ops.collect::<Vec<_>>(), [Op::Load as u32, Op::AccessChain as u32]);
    assert_eq!(add.bytes()[..4], [3, 2, 0x23, 7]);
}

/// A module with one buffer of `u32` and an open kernel, for one wrong use.
fn wrong(use_it: impl FnOnce(&mut Function<'_>, Value, Value) -> Result<(), Error>) -> Error {
    let mut m = Module::new([]);
    let u32_ = m.num(Num::I32).expect("u32");
    let buffer = m.buffer(0, 0, u32_, 4, Access::ReadOnly).expect("a buffer");
    let mut f = m.kernel("wrong", [1, 1, 1]).expect("a kernel");
    let i = f.builtin(BuiltIn::LocalInvocationIndex).expect("an index");
    use_it(&mut f, buffer, i).expect_err("a wrong use")
}

#[test]
fn a_wrong_use_in_a_function_is_an_error() {
    let element = |i| [Step::Field(0), Step::Index(i)];
    assert_eq!(wrong(|f, _, i| f.binary(Op::FAdd, i, i).map(drop)), Error::WrongType(Op::FAdd));
    assert_eq!(wrong(|f, _, i| f.binary(Op::Load, i, i).map(drop)), Error::WrongType(Op::Load));
    assert_eq!(wrong(|f, buffer, _| f.binary(Op::IAdd, buffer, buffer).map(drop)), Error::WrongType(Op::IAdd));
    assert_eq!(wrong(|f, buffer, _| f.load(buffer).map(drop)), Error::WrongType(Op::Load));
    assert_eq!(wrong(|f, _, i| f.load(i).map(drop)), Error::WrongType(Op::Load));
    assert_eq!(wrong(|f, buffer, i| f.access(buffer, &[Step::Index(i)]).map(drop)), Error::WrongType(Op::AccessChain));
    assert_eq!(wrong(|f, buffer, _| f.access(buffer, &[Step::Field(1)]).map(drop)), Error::WrongType(Op::AccessChain));
    assert_eq!(wrong(|f, buffer, i| f.access(buffer, &element(i)).and_then(|to| f.store(to, i))), Error::ReadOnly);
    assert_eq!(wrong(|f, _, i| f.if_(i)), Error::WrongType(Op::BranchConditional));
    assert_eq!(wrong(|f, _, i| f.convert(Op::UConvert, i, Num::I32).map(drop)), Error::WrongType(Op::UConvert));
    assert_eq!(wrong(|f, _, i| f.convert(Op::UConvert, i, Num::I8).map(drop)), Error::Lacks(Capability::Int8));
    assert_eq!(wrong(|f, _, i| f.lane(i, 0).map(drop)), Error::WrongType(Op::CompositeExtract));
    assert_eq!(wrong(|f, _, i| f.vector(&[i; 5]).map(drop)), Error::WrongType(Op::CompositeConstruct));
    assert_eq!(wrong(|f, _, i| f.return_(Some(i))), Error::WrongType(Op::ReturnValue));
    assert_eq!(wrong(|f, _, _| f.constant(Num::I32, 1 << 32).map(drop)), Error::ConstantTooWide);
}

#[test]
fn a_wrong_region_is_an_error() {
    let yes = |f: &mut Function<'_>| f.constant(Num::BOOL, 1);
    assert_eq!(wrong(|f, _, _| f.break_()), Error::NotInLoop);
    assert_eq!(wrong(|f, _, _| f.end()), Error::WrongRegion);
    assert_eq!(wrong(|f, _, _| f.else_()), Error::WrongRegion);
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.else_())), Error::WrongRegion);
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.continuing()).and_then(|()| f.continuing())), Error::WrongRegion);
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.continuing()).and_then(|()| f.break_())), Error::NotInLoop);
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.continuing()).and_then(|()| f.return_(None))), Error::NotInLoop);
    assert_eq!(wrong(|f, _, _| f.return_(None).and_then(|()| f.barrier(Fence::Group))), Error::Unreachable);
    // After a loop that nothing leaves.
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.end()).and_then(|()| f.return_(None))), Error::Unreachable);
    // A continuing part that never gets to its end.
    let inner = wrong(|f, _, _| {
        f.loop_()?;
        f.continuing()?;
        f.loop_()?;
        f.end()
    });
    assert_eq!(inner, Error::Unreachable);
    // A value from one side of an `if` is unknown after it, and on the other side.
    for other_side in [false, true] {
        let hidden = wrong(|f, _, i| {
            let c = yes(f)?;
            f.if_(c)?;
            let x = f.binary(Op::IAdd, i, i)?;
            if other_side {
                f.else_()?;
            } else {
                f.end()?;
            }
            f.binary(Op::IAdd, x, x).map(drop)
        });
        assert_eq!(hidden, Error::OutOfScope);
    }
}

/// The block after such a condition ended the function, which SPIR-V doesn't allow in a continuing part. Found by
/// `what_the_writer_takes_is_valid`.
#[test]
fn both_sides_of_a_condition_leave_a_loop_in_a_continuing_part() {
    let write = || {
        let mut m = Module::new([]);
        let mut f = m.kernel("nested", [1, 1, 1])?;
        let yes = f.constant(Num::BOOL, 1)?;
        f.loop_()?;
        f.if_(yes)?;
        f.break_()?;
        f.end()?;
        f.continuing()?;
        f.loop_()?;
        f.if_(yes)?;
        f.break_()?;
        f.else_()?;
        f.break_()?;
        f.end()?;
        f.continuing()?;
        Ok::<_, Error>((f.end()?, f.end()?, f.finish()?, m.finish()?).3)
    };
    assert_eq!(validate(&write().expect("a module").words), Ok(()));
}

#[test]
fn a_wrong_declaration_is_an_error() {
    let mut m = Module::new([Capability::Int64]);
    let (bool_, u32_, u64_) = (m.num(Num::BOOL).expect("bool"), m.num(Num::I32).expect("u32"), m.num(Num::I64).expect("u64"));
    assert_eq!(m.num(Num::I16), Err(Error::Lacks(Capability::Int16)));
    assert_eq!(m.num(Num::I32.lanes(5)), Err(Error::NoSuchType));
    assert_eq!(m.num(Num { bits: 24, ..Num::I32 }), Err(Error::NoSuchType));
    assert_eq!(m.buffer(0, 0, bool_, 4, Access::ReadOnly), Err(Error::NoLayout));
    assert_eq!(m.buffer(0, 0, u64_, 4, Access::ReadOnly), Err(Error::NoLayout));
    assert_eq!(m.laid_out(&[(u32_, 0), (u64_, 4)]), Err(Error::NoLayout));
    assert_eq!(m.laid_out(&[(u32_, 0), (u32_, 0)]), Err(Error::NoLayout));
    let laid = m.array(u32_, 4, Some(4)).expect("laid out");
    let plain = m.array(u32_, 4, None).expect("plain");
    assert_ne!(laid, plain);
    assert_eq!(m.workgroup(laid), Err(Error::HasLayout));
    assert_eq!(m.structure(&[u32_, laid]), Err(Error::HasLayout));
    assert_eq!(m.buffer(0, 0, plain, 16, Access::ReadOnly), Err(Error::NoLayout));
    assert_eq!(m.array(u32_, 0, None), Err(Error::Empty));
    assert_eq!(m.laid_out(&[]), Err(Error::Empty));
    assert!(m.buffer(0, 0, laid, 16, Access::ReadOnly).is_ok());
    assert_eq!(m.buffer(0, 0, laid, 16, Access::ReadOnly), Err(Error::Twice));
    assert!(m.push_constants(&[(u32_, 0)]).is_ok());
    assert_eq!(m.push_constants(&[(u32_, 0)]), Err(Error::Twice));
    assert_eq!(m.float_rule(FloatRule::DenormPreserve, 32), Err(Error::Lacks(Capability::DenormPreserve)));
    assert_eq!(m.function(&[plain], None).err(), Some(Error::WrongType(Op::Function)));
    assert_eq!(m.kernel("", [1, 1, 1]).err(), Some(Error::BadName));
    assert_eq!(m.kernel("k", [1, 0, 1]).err(), Some(Error::Empty));
    assert_eq!(m.function(&[], Some(u32_)).expect("a function").finish(), Err(Error::NoReturnValue));
    let mut open = m.kernel("k", [1, 1, 1]).expect("a kernel");
    open.loop_().expect("a loop");
    assert_eq!(open.finish(), Err(Error::Unclosed));
    // Dropped, it left nothing, so there can still be a kernel.
    m.kernel("k", [1, 1, 1]).expect("a kernel").finish().expect("finished");
    assert_eq!(m.kernel("k", [1, 1, 1]).err(), Some(Error::Twice));
    assert!(m.finish().is_ok());
    assert_eq!(Module::new([]).finish(), Err(Error::NoKernel));
}

/// A module with `params` parameters on a function, `fields` in a struct, `structs` in each other and `regions` in
/// each other, each region in the last one's `else` or, for a loop, in its body.
fn sized(params: usize, fields: usize, structs: usize, regions: usize) -> Result<Spirv, Error> {
    let mut m = Module::new([]);
    let u32_ = m.num(Num::I32)?;
    m.function(&vec![u32_; params], None)?.finish()?;
    m.structure(&vec![u32_; fields])?;
    let mut nested = m.structure(&[u32_])?;
    for _ in 1..structs {
        nested = m.structure(&[nested])?;
    }
    let mut f = m.kernel("sized", [1, 1, 1])?;
    let yes = f.constant(Num::BOOL, 1)?;
    for n in 0..regions {
        if n % 8 == 7 {
            f.loop_()?;
            f.if_(yes)?;
            f.break_()?;
            f.end()?;
        } else {
            f.if_(yes)?;
            f.else_()?;
        }
    }
    for _ in 0..regions {
        f.end()?;
    }
    f.finish()?;
    m.finish()
}

/// As large as SPIR-V's limits allow.
fn largest() -> Spirv {
    sized(255, 16_383, 255, 1023).expect("a module")
}

#[test]
fn a_module_up_to_the_limits_is_valid_and_one_past_them_is_an_error() {
    assert_eq!(validate(&largest().words), Ok(()));
    for (params, fields, structs, regions) in [(256, 1, 1, 1), (1, 16_384, 1, 1), (1, 1, 256, 1), (1, 1, 1, 1024)] {
        assert_eq!(sized(params, fields, structs, regions), Err(Error::TooLarge));
    }
    // 256 steps into arrays, which count for no limit but this one.
    let mut m = Module::new([]);
    let mut deep = m.num(Num::I32).expect("u32");
    for _ in 0..256 {
        deep = m.array(deep, 1, None).expect("an array");
    }
    let shared = m.workgroup(deep).expect("a variable");
    let mut f = m.kernel("deep", [1, 1, 1]).expect("a kernel");
    let zero = f.constant(Num::I32, 0).expect("0");
    let near = f.access(shared, &[Step::Index(zero); 255]).expect("255 steps");
    assert_eq!(f.access(shared, &[Step::Index(zero); 256]), Err(Error::TooLarge));
    f.access(near, &[Step::Index(zero)]).expect("one more");
    let yes = f.constant(Num::BOOL, 1).expect("true");
    for _ in 0..1023 {
        f.if_(yes).expect("a condition");
    }
    assert_eq!(f.if_(yes), Err(Error::TooLarge));
    assert_eq!(f.loop_(), Err(Error::TooLarge));
    for _ in 0..1023 {
        f.end().expect("closed");
    }
    f.finish().expect("finished");
    // The one more step, put into the first access.
    let mut all = split(&m.finish().expect("a module").words);
    let (first, second) = (find(&all, Op::AccessChain, 0), find(&all, Op::AccessChain, 1));
    let last = all.remove(second);
    all[first][1] = last[1];
    grow(&mut all[first], last[4]);
    assert_eq!(validate(&all.concat()).map_err(|error| error.what), Err("operands that don't fit the instruction"));
}

#[test]
fn names_variables_and_ids_past_the_limits_are_errors() {
    let what = |words: &[u32]| validate(words).map_err(|error| error.what);
    let named = |len: usize| {
        let mut m = Module::new([]);
        m.kernel(&"k".repeat(len), [1, 1, 1])?.finish()?;
        m.finish()
    };
    let mut all = split(&named(65_535).expect("a module").words);
    assert_eq!(what(&all.concat()), Ok(()));
    assert_eq!(named(65_536), Err(Error::TooLarge));
    // Its last byte is the zero at the end.
    let entry = find(&all, Op::EntryPoint, 0);
    *all[entry].last_mut().expect("the name") |= u32::from(b'k') << 24;
    grow(&mut all[entry], 0);
    assert_eq!(what(&all.concat()), Err("a second kernel, or one without a name or with one that is too long"));

    // Outside functions, then in one.
    for (is_local, limit) in [(false, 65_535), (true, 524_287)] {
        let mut m = Module::new([]);
        let u32_ = m.num(Num::I32).expect("u32");
        for _ in 0..if is_local { 0 } else { limit } {
            m.workgroup(u32_).expect("a variable");
        }
        if !is_local {
            assert_eq!(m.workgroup(u32_), Err(Error::TooLarge));
        }
        let mut f = m.kernel("k", [1, 1, 1]).expect("a kernel");
        for _ in 0..if is_local { limit } else { 0 } {
            f.local(u32_).expect("a variable");
        }
        if is_local {
            assert_eq!(f.local(u32_), Err(Error::TooLarge));
        }
        f.finish().expect("finished");
        let mut words = m.finish().expect("a module").words;
        assert_eq!(what(&words), Ok(()));
        let variable = 4 << 16 | Op::Variable as u32;
        let at = words.windows(4).rposition(|i| i[0] == variable).expect("a variable");
        let twin = [variable, words[at + 1], words[3], words[at + 3]];
        words[3] += 1;
        words.splice(at..at, twin);
        assert_eq!(what(&words), Err("more variables than SPIR-V's limit"));
    }

    let mut words = vec![0; 4_194_304];
    words[..4].copy_from_slice(&[0x0723_0203, 0x0001_0300, 0, 4_194_304]);
    assert_eq!(what(&words), Err("more ids than SPIR-V's limit"));
}

/// Each took time with the square of its length once. A debug build would now need minutes for that, and nextest
/// stops a test long before.
#[test]
fn long_modules_are_checked_in_time() {
    const MANY: u32 = 40_000;
    let mut m = Module::new([]);
    for n in 0..MANY {
        m.constant(Num::I32, n.into()).expect("a constant");
    }
    for _ in 0..MANY {
        m.function(&[], None).expect("a function").finish().expect("finished");
    }
    let mut f = m.kernel("long", [1, 1, 1]).expect("a kernel");
    let yes = f.constant(Num::BOOL, 1).expect("true");
    f.loop_().expect("a loop");
    for _ in 0..MANY {
        f.if_(yes).expect("a condition");
        f.continue_().expect("in a loop");
        f.end().expect("closed");
    }
    f.break_().expect("in a loop");
    f.end().expect("closed");
    f.finish().expect("finished");
    assert_eq!(validate(&m.finish().expect("a module").words), Ok(()));
}

/// SPIR-V allows it. rok's MIR refuses it too: whoever proved the index was wrong.
#[test]
fn a_constant_index_past_an_array_is_an_error() {
    let write = |index| {
        let mut m = Module::new([Capability::Int64]);
        let u32_ = m.num(Num::I32)?;
        let four = m.array(u32_, 4, None)?;
        let shared = m.workgroup(four)?;
        let mut f = m.kernel("index", [1, 1, 1])?;
        let index = f.constant(Num::I64, index)?;
        f.access(shared, &[Step::Index(index)])?;
        f.finish()?;
        m.finish()
    };
    assert_eq!(write(4), Err(Error::WrongType(Op::AccessChain)));
    let mut all = split(&write(3).expect("a module").words);
    let is_three = |i: &Vec<u32>| i[0] == 5 << 16 | Op::Constant as u32 && i[3] == 3;
    let at = all.iter().position(is_three).expect("3");
    all[at][3] = 4;
    assert_eq!(validate(&all.concat()).map_err(|error| error.what), Err("operands that don't fit the instruction"));
}

type Instructions = Vec<Vec<u32>>;

fn split(words: &[u32]) -> Instructions {
    let mut all = vec![words[..5].to_vec()];
    let mut rest = &words[5..];
    while let Some(first) = rest.first() {
        let (one, after) = rest.split_at((first >> 16) as usize);
        all.push(one.to_vec());
        rest = after;
    }
    all
}

/// Where the `n`th instruction of this kind is.
fn find(all: &Instructions, op: Op, n: usize) -> usize {
    let places = all.iter().enumerate().skip(1).filter(|(_, i)| i[0] & 0xffff == op as u32);
    places.map(|(at, _)| at).nth(n).expect("an instruction")
}

/// A mistake put into a kernel: its name, the kernel, and the change.
type Mistake = (&'static str, &'static str, fn(&mut Instructions));

/// Adds a word to an instruction.
fn grow(i: &mut Vec<u32>, word: u32) {
    i.push(word);
    i[0] += 1 << 16;
}

/// The next free id.
fn fresh(all: &mut Instructions) -> u32 {
    all[0][3] += 1;
    all[0][3] - 1
}

/// Each is refused by our validator and by `spirv-val`. The kernel `limits` is `largest`.
const MISTAKES: &[Mistake] = &[
    ("a missing capability", "rest", |all| drop(all.remove(find(all, Op::Capability, 3)))),
    ("a missing extension", "rest", |all| drop(all.remove(find(all, Op::Extension, 0)))),
    ("a type declared twice", "add", |all| {
        let at = find(all, Op::TypeFloat, 0);
        let mut twin = all[at].clone();
        twin[1] = all[0][3];
        all[0][3] += 1;
        all.insert(at + 1, twin);
    }),
    ("no stride", "add", |all| drop(all.remove(find(all, Op::Decorate, 0)))),
    ("no offset", "add", |all| drop(all.remove(find(all, Op::MemberDecorate, 0)))),
    ("an offset between two words", "find", |all| {
        let at = find(all, Op::MemberDecorate, 2);
        all[at][4] = 2;
    }),
    ("fields on top of each other", "find", |all| {
        let at = find(all, Op::MemberDecorate, 2);
        all[at][4] = 0;
    }),
    ("no descriptor set", "add", |all| {
        let at = all.iter().position(|i| i[0] & 0xffff == Op::Decorate as u32 && i[2] == 34).expect("a set");
        all.remove(at);
    }),
    ("no block", "add", |all| {
        let at = all.iter().position(|i| i[0] & 0xffff == Op::Decorate as u32 && i[2] == 2).expect("a block");
        all.remove(at);
    }),
    ("an input the kernel doesn't list", "add", |all| {
        let at = find(all, Op::EntryPoint, 0);
        all[at].pop();
        all[at][0] -= 1 << 16;
    }),
    ("a condition without a merge", "add", |all| drop(all.remove(find(all, Op::SelectionMerge, 0)))),
    ("a loop without a merge", "find", |all| drop(all.remove(find(all, Op::LoopMerge, 0)))),
    ("a way back from the middle of a loop", "find", |all| {
        // The first `break` goes to the loop's start.
        let (start, leave) = (all[find(all, Op::Label, 1)][1], find(all, Op::Branch, 2));
        all[leave][1] = start;
    }),
    ("a branch into another region", "sum", |all| {
        // The end of the first `if`'s first side goes to where the loop's body starts.
        let (inside, leave) = (all[find(all, Op::Label, 5)][1], find(all, Op::Branch, 0));
        all[leave][1] = inside;
    }),
    ("a value from one side of a condition", "sum", |all| {
        // The other side stores what the first side loaded.
        let (from, to) = (find(all, Op::Store, 0), find(all, Op::Store, 1));
        all[to][2] = all[from][2];
    }),
    ("a value before it is made", "add", |all| {
        let (from, to) = (find(all, Op::Load, 3), find(all, Op::AccessChain, 1));
        all[to][4] = all[from][2];
    }),
    ("a float added as an int", "add", |all| {
        let at = find(all, Op::FAdd, 0);
        all[at][0] = 5 << 16 | Op::IAdd as u32;
    }),
    ("a comparison that gives no bool", "add", |all| {
        let (float, at) = (all[find(all, Op::TypeFloat, 0)][1], find(all, Op::ULessThan, 0));
        all[at][1] = float;
    }),
    ("a write to push constants", "add", |all| {
        let (from, to) = (all[find(all, Op::AccessChain, 0)][2], find(all, Op::Store, 0));
        all[to] = vec![3 << 16 | Op::Store as u32, from, all[find(all, Op::Load, 1)][2]];
    }),
    ("a function that calls itself", "rest", |all| {
        let (this, at) = (all[find(all, Op::Function, 0)][2], find(all, Op::FMul, 0));
        let (ty, id) = (all[at][1], all[at][2]);
        let (a, b) = (all[at][3], all[at][4]);
        all[at] = vec![6 << 16 | Op::FunctionCall as u32, ty, id, this, a, b];
    }),
    ("a block that doesn't end", "add", |all| drop(all.remove(find(all, Op::Return, 0)))),
    ("a variable after other code", "find", |all| {
        let from = find(all, Op::Variable, 4);
        let variable = all.remove(from);
        all.insert(from + 1, variable);
    }),
    ("a barrier for the whole device", "sum", |all| {
        // Its execution scope is the constant 1.
        let u32_ = all[find(all, Op::TypeInt, 0)][1];
        let one = all.iter().find(|i| i[0] & 0xffff == Op::Constant as u32 && i[1] == u32_ && i[3] == 1).expect("1")[2];
        let at = find(all, Op::ControlBarrier, 0);
        all[at][1] = one;
    }),
    ("a function that calls the kernel", "rest", |all| {
        let kernel = all[find(all, Op::EntryPoint, 0)][2];
        let (at, id) = (find(all, Op::FunctionEnd, 0) + 1, [(); 4].map(|()| fresh(all)));
        let (nothing, takes_nothing) = (all[find(all, Op::Function, 1)][1], all[find(all, Op::Function, 1)][4]);
        let end = all.len();
        assert!(at < end);
        all.extend([
            vec![5 << 16 | Op::Function as u32, nothing, id[0], 0, takes_nothing],
            vec![2 << 16 | Op::Label as u32, id[1]],
            vec![4 << 16 | Op::FunctionCall as u32, nothing, id[2], kernel],
            vec![1 << 16 | Op::Return as u32],
            vec![1 << 16 | Op::FunctionEnd as u32],
        ]);
    }),
    ("two inputs for one built-in value", "add", |all| {
        let at = all.iter().position(|i| i[0] & 0xffff == Op::Decorate as u32 && i[2] == 11).expect("a built-in value");
        let (mut mark, input, id) = (all[at].clone(), all[at][1], fresh(all));
        mark[1] = id;
        let mut twin = all.iter().find(|i| i[0] & 0xffff == Op::Variable as u32 && i[2] == input).expect("its variable").clone();
        twin[2] = id;
        let functions = find(all, Op::Function, 0);
        all.insert(functions, twin);
        all.insert(at, mark);
        let entry = find(all, Op::EntryPoint, 0);
        grow(&mut all[entry], id);
    }),
    ("a return from a continuing part", "rest", |all| {
        // One side of the condition in it.
        let (at, by) = (find(all, Op::Store, 2) + 1, all[find(all, Op::FunctionParameter, 0)][2]);
        assert_eq!(all[at][0] & 0xffff, Op::Branch as u32);
        all[at] = vec![2 << 16 | Op::ReturnValue as u32, by];
    }),
    ("256 parameters", "limits", |all| {
        let at = find(all, Op::TypeFunction, 0);
        let (u32_, param) = (all[at][3], fresh(all));
        grow(&mut all[at], u32_);
        let label = find(all, Op::Label, 0);
        all.insert(label, vec![3 << 16 | Op::FunctionParameter as u32, u32_, param]);
    }),
    ("16,384 fields", "limits", |all| {
        let at = find(all, Op::TypeStruct, 0);
        let u32_ = all[at][2];
        grow(&mut all[at], u32_);
    }),
    ("256 structs in each other", "limits", |all| {
        let last = all.iter().rposition(|i| i[0] & 0xffff == Op::TypeStruct as u32).expect("a struct");
        let one_more = vec![3 << 16 | Op::TypeStruct as u32, fresh(all), all[last][1]];
        all.insert(last + 1, one_more);
    }),
    ("1,024 regions in each other", "limits", |all| {
        // In the innermost, the last to be opened.
        let last = all.iter().rposition(|i| i[0] & 0xffff == Op::SelectionMerge as u32).expect("a condition");
        let yes = all[last + 1][1];
        let label = (last..all.len()).filter(|&at| all[at][0] & 0xffff == Op::Label as u32).nth(1).expect("its else");
        let (inside, after) = (fresh(all), fresh(all));
        let one_more = [
            vec![3 << 16 | Op::SelectionMerge as u32, after, 0],
            vec![4 << 16 | Op::BranchConditional as u32, yes, inside, after],
            vec![2 << 16 | Op::Label as u32, inside],
            vec![2 << 16 | Op::Branch as u32, after],
            vec![2 << 16 | Op::Label as u32, after],
        ];
        let after = all.split_off(label + 1);
        all.extend(one_more.into_iter().chain(after));
    }),
];

fn mistaken(kernel: &str, change: fn(&mut Instructions)) -> Vec<u32> {
    let mut all = split(&module(kernel).words);
    change(&mut all);
    all.concat()
}

#[test]
fn a_mistake_is_found() {
    let mut out = String::new();
    for (name, kernel, change) in MISTAKES {
        let words = mistaken(kernel, *change);
        assert_ne!(words, module(kernel).words, "{name}: nothing changed");
        let error = validate(&words).expect_err(name);
        writeln!(out, "{name}: {}", error.what).expect("a string");
    }
    assert_same("mistakes.txt", &out);
}

/// Numbers that look random, the same in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
        usize::try_from(self.0 >> 33).expect("31 bits") % n
    }

    fn pick(&mut self, all: &[Value]) -> Value {
        all[self.below(all.len())]
    }
}

/// A module made by random calls, most of them wrong, and how many the writer took. `None`: a region that can't be closed,
/// because a loop's continuing part can't reach its end.
fn random(seed: u64) -> Option<(Spirv, usize)> {
    let mut random = Random(seed);
    let mut m = Module::new([Capability::Int64]);
    let types = NUMS.map(|num| m.num(num).expect("a type"));
    let [u32_, f32_, ..] = types;
    let pair = m.laid_out(&[(u32_, 0), (f32_, 4)]).expect("a struct");
    let pairs = m.array(pair, 3, Some(8)).expect("an array");
    let plain = m.structure(&[f32_, u32_]).expect("a struct");
    let plain = m.array(plain, 5, None).expect("an array");
    let mut everywhere = vec![
        m.buffer(0, 0, u32_, 4, Access::ReadWrite).expect("a buffer"),
        m.buffer(0, 1, pairs, 24, Access::ReadWrite).expect("a buffer"),
        m.buffer(2, 0, f32_, 4, Access::ReadOnly).expect("a buffer"),
        m.push_constants(&[(u32_, 0), (pair, 4)]).expect("push constants"),
        m.workgroup(plain).expect("the group's memory"),
    ];
    let constants = [(Num::I32, 1), (Num::BOOL, 1), (Num::BOOL, 0), (Num::F32, 0), (Num::I64, 7)];
    everywhere.extend(constants.map(|(num, bits)| m.constant(num, bits).expect("a constant")));
    let yes = everywhere[6];
    let mut functions = Vec::new();
    let mut taken = 0;
    for _ in 0..random.below(3) {
        let mut f = m.function(&[u32_, f32_], None).expect("a function");
        let mut values = everywhere.clone();
        values.extend([f.param(0), f.param(1)].into_iter().flatten());
        taken += fill(&mut f, &mut random, values, yes, &functions, 60)?;
        functions.push(f.finish().expect("finished"));
    }
    let mut f = m.kernel("random", [8, 1, 1]).expect("a kernel");
    taken += fill(&mut f, &mut random, everywhere, yes, &functions, 200)?;
    f.finish().expect("finished");
    Some((m.finish().expect("a module"), taken))
}

const NUMS: [Num; 5] = [Num::I32, Num::F32, Num::BOOL, Num::I64, Num::F32.lanes(3)];

/// Writes a function of `calls` random calls with `values`, of which `yes` is true. `None` as for `random`.
fn fill(
    f: &mut Function<'_>,
    random: &mut Random,
    mut values: Vec<Value>,
    yes: Value,
    functions: &[FunctionId],
    calls: usize,
) -> Option<usize> {
    const OPS: [Op; 14] = [
        Op::IAdd,
        Op::ShiftLeftLogical,
        Op::UDiv,
        Op::FAdd,
        Op::FMul,
        Op::SLessThan,
        Op::IEqual,
        Op::FOrdLessThan,
        Op::FUnordNotEqual,
        Op::LogicalAnd,
        Op::LogicalNotEqual,
        Op::ConvertUToF,
        Op::Bitcast,
        Op::Select,
    ];
    let types = NUMS.map(|num| f.num(num).expect("a type"));
    values.extend(types.map(|ty| f.local(ty).expect("a local")));
    let (mut taken, mut depth) = (0, 0usize);
    for _ in 0..calls {
        let (a, b, c) = (random.pick(&values), random.pick(&values), random.pick(&values));
        let made = match random.below(22) {
            0..=2 => f.load(a),
            3..=5 => f.binary(OPS[random.below(OPS.len())], a, b),
            6 => f.access(a, &[Step::Field(0), Step::Index(b)]),
            20 => f.access(a, &[Step::Index(b), Step::Field(1)]),
            7 => f.select(a, b, c),
            8 => f.convert(OPS[random.below(OPS.len())], a, NUMS[random.below(NUMS.len())]),
            9 => f.builtin([BuiltIn::GlobalInvocationId, BuiltIn::LocalInvocationIndex][random.below(2)]),
            10 => f.lane(a, 1),
            11 => f.vector(&[a, b, c]),
            other => {
                let mut done = match other {
                    12 | 13 => f.store(a, b),
                    14 if depth < 6 => f.if_(a).inspect(|()| depth += 1),
                    15 => f.else_(),
                    16 if depth < 6 => f.loop_().inspect(|()| depth += 1),
                    17 if depth > 0 => match random.below(8) {
                        0 => f.return_(None),
                        1..=3 => f.continue_(),
                        _ => f.break_(),
                    },
                    21 if random.below(2) == 0 => f.barrier(Fence::GroupAndBuffers),
                    21 if !functions.is_empty() => f.call(functions[random.below(functions.len())], &[a, b]).map(drop),
                    18 => {
                        // A way out first: a loop that nothing leaves would end it all.
                        if f.if_(yes).is_ok() {
                            let _ = f.break_();
                            f.end().expect("closed");
                        }
                        f.continuing()
                    }
                    19 => Err(Error::Unreachable),
                    _ => Err(Error::WrongRegion),
                };
                // Nothing can run here: go on after the region, or on the other side of a condition.
                if done == Err(Error::Unreachable) && depth > 0 {
                    let _ = f.break_();
                    done = if random.below(2) == 0 { f.else_() } else { Err(Error::WrongRegion) };
                    if done.is_err() {
                        done = f.end().inspect(|()| depth -= 1);
                    }
                }
                taken += usize::from(done.is_ok());
                continue;
            }
        };
        if let Ok(value) = made {
            values.push(value);
            taken += 1;
        }
    }
    for _ in 0..depth {
        f.end().ok()?;
    }
    Some(taken)
}

#[test]
fn what_the_writer_takes_is_valid() {
    let (mut taken, mut modules) = (0, 0);
    for seed in 0..1500 {
        let Some((module, calls)) = random(seed) else { continue };
        assert_eq!(validate(&module.words), Ok(()), "seed {seed}");
        taken += calls;
        modules += 1;
    }
    assert!(modules > 900 && taken > modules * 20, "{modules} modules of {taken} calls");
}

fn whole() -> Vec<Instructions> {
    let kernels = kernels::ALL.iter().map(|(_, write)| write().expect("a module"));
    let random = (0..40).filter_map(|seed| Some(random(seed)?.0));
    kernels.chain(random).map(|module| split(&module.words)).collect()
}

/// A module with one to three changes: a word, or an instruction that is gone, doubled, moved or taken from another
/// place, with an id of its own.
fn damaged(random: &mut Random, whole: &[Instructions]) -> Vec<u32> {
    let mut all = whole[random.below(whole.len())].clone();
    for _ in 0..=random.below(3) {
        damage(random, &mut all);
    }
    all.concat()
}

fn damage(random: &mut Random, all: &mut Instructions) {
    let bound = all[0][3] as usize;
    let at = 1 + random.below(all.len() - 1);
    let other = 1 + random.below(all.len() - 1);
    match random.below(10) {
        0 => drop(all.remove(at)),
        1 => all.insert(at, all[at].clone()),
        2 => all.swap(at, other),
        3 => {
            // Where the result's id is, if it has one: after its type.
            let mut twin = all[at].clone();
            let id = 2.min(twin.len() - 1);
            twin[id] = fresh(all);
            all.insert(at + 1, twin);
        }
        4 => {
            // The same kind of instruction, from elsewhere: two entries of a list become alike.
            let (from, len) = (all[other].clone(), all[at].len());
            if from[0] == all[at][0] && len > 1 {
                let word = 1 + random.below(len - 1);
                all[at][word] = from[word];
            }
        }
        5 | 6 => {
            // Another instruction with as many words, or another number in a type, a constant or a decoration.
            let (from, len) = (all[other][0], all[at].len());
            if from >> 16 == all[at][0] >> 16 && random.below(2) == 0 {
                all[at][0] = from;
            } else {
                const NUMBERS: [u32; 12] = [0, 1, 2, 3, 4, 8, 12, 16, 24, 32, 64, 128];
                all[at][len - 1] = NUMBERS[random.below(NUMBERS.len())];
            }
        }
        _ => {
            let word = random.below(all[at].len());
            // Often another id, sometimes anything.
            all[at][word] = match random.below(4) {
                0 => all[at][word] ^ 1 << random.below(32),
                1 => u32::try_from(random.below(70)).expect("small"),
                _ => u32::try_from(random.below(bound)).expect("an id"),
            };
        }
    }
}

#[test]
fn damage_never_stops_the_reader() {
    let mut random = Random(47);
    let whole = whole();
    let mut refused = 0;
    for _ in 0..20_000 {
        let words = damaged(&mut random, &whole);
        refused += usize::from(validate(&words).is_err());
        let _ = text(&words);
    }
    assert!(refused > 10_000, "{refused}");
    let words = module("find").words;
    for len in 0..words.len() {
        assert!(validate(&words[..len]).is_err(), "cut at {len}");
    }
}

/// A line for each module and each mistake: what `spirv-val` has to say, and of which bytes.
fn verdicts() -> Vec<(String, bool, Vec<u32>)> {
    let names = kernels::ALL.iter().map(|kernel| kernel.0).chain(["limits"]);
    let kernels = names.map(|name| (name.to_owned(), true, module(name).words));
    let mistakes = MISTAKES.iter().map(|(name, kernel, change)| (format!("{kernel}, {name}"), false, mistaken(kernel, *change)));
    kernels.chain(mistakes).collect()
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// `verdicts.txt` was checked by the test below. This says that these are still the bytes it checked.
#[test]
fn spirv_val_has_seen_these_bytes() {
    let mut out = String::new();
    for (name, is_valid, words) in verdicts() {
        let hash = Sha256::digest(bytes(&words)).first_chunk().map_or(0, |start| u128::from_be_bytes(*start));
        writeln!(out, "{hash:032x} {} {name}", if is_valid { "valid  " } else { "invalid" }).expect("a string");
    }
    assert_same("verdicts.txt", &out);
}

#[test]
#[ignore = "needs spirv-val, which nothing here installs: docs/spirv.md"]
fn spirv_val_agrees() {
    let tool = env::var_os("ROK_SPIRV_VAL").expect("ROK_SPIRV_VAL: the path of spirv-val");
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let says_valid = |name: &str, words: &[u32]| {
        let file = folder.join(name);
        fs::write(&file, bytes(words)).expect("write a module");
        let out = Command::new(&tool).args(["--target-env", "vulkan1.1"]).arg(&file).output().expect("run spirv-val");
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout))
    };
    for (name, is_valid, words) in verdicts() {
        let (says, why) = says_valid(&format!("{}.spv", name.replace([' ', ',', '\''], "_")), &words);
        assert_eq!(says, is_valid, "{name}: {why}");
    }
    for (seed, (module, _)) in (0..1500).filter_map(|seed| Some((seed, random(seed)?))) {
        let (says, why) = says_valid("random.spv", &module.words);
        assert!(says, "seed {seed}: {why}");
    }
    // What our validator accepts, spirv-val does too.
    let mut random = Random(4747);
    let whole = whole();
    let mut seen: HashSet<Vec<u32>> = whole.iter().map(|module| module.concat()).collect();
    let before = seen.len();
    let mut wrong = Vec::new();
    for _ in 0..2_000_000 {
        let words = damaged(&mut random, &whole);
        if validate(&words).is_ok() && !seen.contains(&words) {
            let (says, why) = says_valid("damaged.spv", &words);
            if !says {
                fs::write(folder.join(format!("wrong-{}.spv", wrong.len())), bytes(&words)).expect("write a module");
                wrong.push(why);
            }
            seen.insert(words);
        }
    }
    let accepted = seen.len() - before;
    println!("{accepted} different damaged modules that ours accepts");
    assert!(wrong.is_empty(), "{}: {:#?}", wrong.len(), wrong.iter().take(20).collect::<Vec<_>>());
    assert!(accepted > 10_000, "{accepted}");
}

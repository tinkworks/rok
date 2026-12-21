//! What code is made for: one record that every artifact is keyed by (docs/design.md, choice 7). Nothing
//! here reads the host. The command line does, once, to pick the default.

/// The processor. Each has a fixed baseline of features; `Features` names what a build adds to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arch {
    /// Baseline on macOS: what Apple's M1 has.
    Aarch64,
    /// No back end yet, so its baseline isn't chosen.
    X86_64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Os {
    MacOs,
    Ios,
    Linux,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Environment {
    Device,
    Simulator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectFormat {
    MachO,
    Elf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Version {
    pub major: u16,
    pub minor: u8,
    pub patch: u8,
}

/// CPU or GPU features beyond the architecture's baseline, one bit each. None is named yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Features(pub u64);

impl Features {
    pub const BASELINE: Self = Self(0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub arch: Arch,
    pub os: Os,
    pub environment: Environment,
    pub min_os: Version,
    pub sdk: Version,
    /// Bytes in a page of memory: what segments are aligned to.
    pub page_size: u32,
    pub format: ObjectFormat,
    pub features: Features,
}

impl Target {
    pub const AARCH64_MACOS: Self = Self {
        arch: Arch::Aarch64,
        os: Os::MacOs,
        environment: Environment::Device,
        min_os: Version { major: 13, minor: 0, patch: 0 },
        sdk: Version { major: 15, minor: 0, patch: 0 },
        page_size: 0x4000,
        format: ObjectFormat::MachO,
        features: Features::BASELINE,
    };
}

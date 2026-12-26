#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceDomain {
    Fs,
    Net,
    Pid,
}

impl NamespaceDomain {
    #[inline(always)]
    const fn code(self) -> u8 {
        match self {
            NamespaceDomain::Fs => crate::spec::generated::namespace_acl::DOMAIN_FS,
            NamespaceDomain::Net => crate::spec::generated::namespace_acl::DOMAIN_NET,
            NamespaceDomain::Pid => crate::spec::generated::namespace_acl::DOMAIN_PID,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceOp {
    Cross,
}

impl NamespaceOp {
    #[inline(always)]
    const fn code(self) -> u8 {
        match self {
            NamespaceOp::Cross => crate::spec::generated::namespace_acl::OP_CROSS,
        }
    }
}

#[inline(always)]
pub fn allows(pid: u32, domain: NamespaceDomain, op: NamespaceOp) -> bool {
    if !crate::spec::generated::HAS_GENERATED {
        return false;
    }
    let domain = domain.code();
    let op = op.code();
    for entry in crate::spec::generated::namespace_acl::NAMESPACE_ACL_ENTRIES {
        if entry.pid == pid && entry.domain == domain && entry.op == op {
            return true;
        }
    }
    false
}

#[inline(always)]
pub fn allow_fs_cross(pid: u32) -> bool {
    allows(pid, NamespaceDomain::Fs, NamespaceOp::Cross)
}

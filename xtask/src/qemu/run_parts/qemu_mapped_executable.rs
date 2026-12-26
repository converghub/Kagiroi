//! Kernel- and code-signing-observed binding between a direct QEMU child and
//! the executable snapshot selected by the strict no-build contract.
//!
//! An arbitrary executable mapping is not the process's main executable.  In
//! particular, a hostile main executable can `mmap` the expected snapshot and
//! satisfy a region scan.  The macOS implementation instead retains the
//! expected vnode before spawn, validates its complete digest and static code
//! identity, captures the direct child's exact audit token (`pid` +
//! `pidversion`), stops only that execution through the token, and asks
//! Security.framework for that audit token's
//! dynamic main-code identity.  The child remains stopped until the caller has
//! installed the exact serial runtime, so no secret-bearing serial write can
//! race this identity transition.

use super::QemuExecutableIdentity;
#[cfg(target_vendor = "apple")]
use anyhow::Context as _;
use anyhow::{Result, bail};

#[cfg(target_vendor = "apple")]
mod macos {
    use super::*;
    use sha2::{Digest as _, Sha256};
    use std::cmp::Ordering;
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io;
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::time::{Duration, Instant};

    const TASK_AUDIT_TOKEN_V2: u32 = 15;
    const TASK_AUDIT_TOKEN_COUNT_V2: libc::mach_msg_type_number_t = 8;
    const QEMU_EXECUTABLE_MAX_BYTES_V2: u64 = 512 * 1024 * 1024;
    const QEMU_STOP_TIMEOUT_V2: Duration = Duration::from_secs(5);
    const QEMU_STOP_POLL_V2: Duration = Duration::from_millis(1);
    const MACOS_PROCESS_STATUS_STOPPED_V2: u32 = 4;
    const MAX_CODE_HASHES_V2: isize = 8;
    const MAX_CODE_HASH_BYTES_V2: isize = 64;

    const K_SEC_CS_CHECK_ALL_ARCHITECTURES_V2: u32 = 1 << 0;
    const K_SEC_CS_STRICT_VALIDATE_V2: u32 = 1 << 4;
    const K_SEC_CS_SIGNING_INFORMATION_V2: u32 = 1 << 1;
    const K_SEC_CS_DYNAMIC_INFORMATION_V2: u32 = 1 << 3;
    const K_SEC_CODE_STATUS_VALID_V2: u32 = 0x0000_0001;
    const K_SEC_CODE_STATUS_DEBUGGED_V2: u32 = 0x1000_0000;
    const K_CF_NUMBER_SINT32_TYPE_V2: isize = 3;

    type CfTypeRefV2 = *const c_void;
    type CfDictionaryRefV2 = *const c_void;
    type CfArrayRefV2 = *const c_void;
    type CfDataRefV2 = *const c_void;
    type CfNumberRefV2 = *const c_void;
    type CfUrlRefV2 = *const c_void;
    type SecCodeRefV2 = *const c_void;
    type SecStaticCodeRefV2 = *const c_void;

    #[repr(C)]
    struct CfDictionaryKeyCallbacksV2 {
        version: isize,
        retain: usize,
        release: usize,
        copy_description: usize,
        equal: usize,
        hash: usize,
    }

    #[repr(C)]
    struct CfDictionaryValueCallbacksV2 {
        version: isize,
        retain: usize,
        release: usize,
        copy_description: usize,
        equal: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    struct AuditTokenV2 {
        words: [u32; 8],
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: CfDictionaryKeyCallbacksV2;
        static kCFTypeDictionaryValueCallBacks: CfDictionaryValueCallbacksV2;

        fn CFRelease(value: CfTypeRefV2);
        fn CFGetTypeID(value: CfTypeRefV2) -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFArrayGetCount(array: CfArrayRefV2) -> isize;
        fn CFArrayGetValueAtIndex(array: CfArrayRefV2, index: isize) -> CfTypeRefV2;
        fn CFDataCreate(allocator: CfTypeRefV2, bytes: *const u8, length: isize) -> CfDataRefV2;
        fn CFDataGetTypeID() -> usize;
        fn CFDataGetLength(data: CfDataRefV2) -> isize;
        fn CFDataGetBytePtr(data: CfDataRefV2) -> *const u8;
        fn CFDictionaryCreate(
            allocator: CfTypeRefV2,
            keys: *const CfTypeRefV2,
            values: *const CfTypeRefV2,
            count: isize,
            key_callbacks: *const CfDictionaryKeyCallbacksV2,
            value_callbacks: *const CfDictionaryValueCallbacksV2,
        ) -> CfDictionaryRefV2;
        fn CFDictionaryGetValue(dictionary: CfDictionaryRefV2, key: CfTypeRefV2) -> CfTypeRefV2;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(number: CfNumberRefV2, number_type: isize, value: *mut c_void) -> u8;
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: CfTypeRefV2,
            bytes: *const u8,
            length: isize,
            is_directory: u8,
        ) -> CfUrlRefV2;
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecGuestAttributeAudit: CfTypeRefV2;
        static kSecCodeInfoCdHashes: CfTypeRefV2;
        static kSecCodeInfoDigestAlgorithm: CfTypeRefV2;
        static kSecCodeInfoDigestAlgorithms: CfTypeRefV2;
        static kSecCodeInfoStatus: CfTypeRefV2;
        static kSecCodeInfoUnique: CfTypeRefV2;

        fn SecStaticCodeCreateWithPath(
            path: CfUrlRefV2,
            flags: u32,
            code: *mut SecStaticCodeRefV2,
        ) -> i32;
        fn SecStaticCodeCheckValidity(
            code: SecStaticCodeRefV2,
            flags: u32,
            requirement: CfTypeRefV2,
        ) -> i32;
        fn SecCodeCopyGuestWithAttributes(
            host: SecCodeRefV2,
            attributes: CfDictionaryRefV2,
            flags: u32,
            code: *mut SecCodeRefV2,
        ) -> i32;
        fn SecCodeCheckValidity(code: SecCodeRefV2, flags: u32, requirement: CfTypeRefV2) -> i32;
        fn SecCodeCopySigningInformation(
            code: SecStaticCodeRefV2,
            flags: u32,
            information: *mut CfDictionaryRefV2,
        ) -> i32;
    }

    #[link(name = "bsm")]
    unsafe extern "C" {
        fn audit_token_to_pid(token: AuditTokenV2) -> libc::pid_t;
        fn audit_token_to_pidversion(token: AuditTokenV2) -> libc::c_int;
    }

    unsafe extern "C" {
        // The SDK `mach_task_self()` macro reads this port; libc's wrapper is deprecated.
        static mach_task_self_: libc::mach_port_t;
        fn task_name_for_pid(
            target_task: libc::mach_port_t,
            pid: libc::pid_t,
            task_name: *mut libc::mach_port_t,
        ) -> libc::kern_return_t;
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
        fn proc_signal_with_audittoken(
            token: *mut AuditTokenV2,
            signal: libc::c_int,
        ) -> libc::c_int;
    }

    struct CreatedCfV2(CfTypeRefV2);

    impl CreatedCfV2 {
        fn require(value: CfTypeRefV2, context: &'static str) -> Result<Self> {
            if value.is_null() {
                bail!(context);
            }
            Ok(Self(value))
        }

        fn as_ptr(&self) -> CfTypeRefV2 {
            self.0
        }
    }

    impl Drop for CreatedCfV2 {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) };
        }
    }

    struct TaskNameV2(libc::mach_port_t);

    impl Drop for TaskNameV2 {
        fn drop(&mut self) {
            unsafe {
                mach_port_deallocate(mach_task_self_, self.0);
            }
        }
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct ProcessStartV2 {
        process_id: u32,
        parent_process_id: u32,
        seconds: u64,
        microseconds: u64,
    }

    impl ProcessStartV2 {
        fn exact_identity(&self) -> String {
            format!(
                "macos_proc_bsdinfo:{}:{}:{}",
                self.process_id, self.seconds, self.microseconds
            )
        }
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct CodeHashV2 {
        algorithm: i32,
        bytes: Vec<u8>,
    }

    struct RetainedExpectedExecutableV2 {
        descriptor: OwnedFd,
        expected: QemuExecutableIdentity,
        expected_sha256: [u8; 32],
        static_code_hashes: Vec<CodeHashV2>,
    }

    pub(crate) struct QemuMappedExecutableVerifierV2 {
        retained: RetainedExpectedExecutableV2,
    }

    #[derive(Debug)]
    struct StoppedProcessV2 {
        audit_token: AuditTokenV2,
        armed: bool,
    }

    #[derive(Debug)]
    pub(crate) struct VerifiedStoppedQemuExecutableV2 {
        stopped: StoppedProcessV2,
    }

    impl StoppedProcessV2 {
        fn new(audit_token: AuditTokenV2) -> Self {
            Self {
                audit_token,
                armed: true,
            }
        }

        fn resume_exact(&mut self) -> Result<()> {
            if !self.armed {
                bail!("QEMU_MAPPED_EXECUTABLE_RESUME_REUSED");
            }
            if unsafe { proc_signal_with_audittoken(&mut self.audit_token, libc::SIGCONT) } != 0 {
                return Err(io::Error::last_os_error())
                    .context("QEMU_MAPPED_EXECUTABLE_EXACT_RESUME_FAILED");
            }
            self.armed = false;
            Ok(())
        }
    }

    impl Drop for StoppedProcessV2 {
        fn drop(&mut self) {
            if !self.armed {
                return;
            }
            unsafe {
                proc_signal_with_audittoken(&mut self.audit_token, libc::SIGCONT);
            }
        }
    }

    impl VerifiedStoppedQemuExecutableV2 {
        pub(crate) fn resume(mut self) -> Result<()> {
            self.stopped.resume_exact()
        }
    }

    fn timestamp_ns(seconds: i64, nanoseconds: i64) -> i128 {
        i128::from(seconds)
            .saturating_mul(1_000_000_000)
            .saturating_add(i128::from(nanoseconds))
    }

    fn expected_metadata_matches(expected: &QemuExecutableIdentity, observed: &libc::stat) -> bool {
        observed.st_size >= 0
            && (observed.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFREG as u32
            && expected.device == observed.st_dev as u64
            && expected.inode == observed.st_ino as u64
            && expected.uid == observed.st_uid
            && expected.mode == observed.st_mode as u32 & 0o7777
            && expected.link_count == observed.st_nlink as u64
            && expected.len == observed.st_size as u64
            && expected.modified_ns == timestamp_ns(observed.st_mtime, observed.st_mtime_nsec)
            && expected.changed_ns == timestamp_ns(observed.st_ctime, observed.st_ctime_nsec)
    }

    fn stat_descriptor(descriptor: RawFd) -> Result<libc::stat> {
        let mut value = std::mem::MaybeUninit::<libc::stat>::zeroed();
        if unsafe { libc::fstat(descriptor, value.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error()).context("QEMU_MAPPED_EXECUTABLE_FSTAT_FAILED");
        }
        Ok(unsafe { value.assume_init() })
    }

    fn constant_time_bytes_equal(left: &[u8], right: &[u8]) -> bool {
        if left.len() != right.len() {
            return false;
        }
        let mut difference = 0u8;
        for index in 0..left.len() {
            // Volatile reads prevent the compiler from replacing this with a
            // short-circuiting equality routine.
            difference |= unsafe { std::ptr::read_volatile(left.as_ptr().add(index)) }
                ^ unsafe { std::ptr::read_volatile(right.as_ptr().add(index)) };
        }
        difference == 0
    }

    fn audit_tokens_equal(left: &AuditTokenV2, right: &AuditTokenV2) -> bool {
        let mut difference = 0u32;
        for index in 0..left.words.len() {
            difference |= left.words[index] ^ right.words[index];
        }
        difference == 0
    }

    fn hash_descriptor_sha256(descriptor: RawFd, maximum: u64) -> Result<([u8; 32], u64)> {
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        let mut offset = 0u64;
        loop {
            let offset_i64 =
                i64::try_from(offset).context("QEMU_MAPPED_EXECUTABLE_DIGEST_OFFSET_OVERFLOW")?;
            let read = unsafe {
                libc::pread(
                    descriptor,
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    offset_i64,
                )
            };
            if read < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error).context("QEMU_MAPPED_EXECUTABLE_DIGEST_READ_FAILED");
            }
            if read == 0 {
                break;
            }
            let read =
                usize::try_from(read).context("QEMU_MAPPED_EXECUTABLE_DIGEST_READ_OVERFLOW")?;
            offset = offset
                .checked_add(read as u64)
                .context("QEMU_MAPPED_EXECUTABLE_DIGEST_LENGTH_OVERFLOW")?;
            if offset > maximum {
                bail!("QEMU_MAPPED_EXECUTABLE_DIGEST_EXCEEDS_BOUND");
            }
            digest.update(&buffer[..read]);
        }
        buffer.fill(0);
        Ok((digest.finalize().into(), offset))
    }

    fn decode_expected_sha256(expected: &str) -> Result<[u8; 32]> {
        let encoded = expected
            .strip_prefix("sha256:")
            .context("QEMU_MAPPED_EXECUTABLE_EXPECTED_DIGEST_INVALID")?;
        if encoded.len() != 64
            || !encoded
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            bail!("QEMU_MAPPED_EXECUTABLE_EXPECTED_DIGEST_INVALID");
        }
        let decoded =
            hex::decode(encoded).context("QEMU_MAPPED_EXECUTABLE_EXPECTED_DIGEST_INVALID")?;
        decoded
            .try_into()
            .map_err(|_| anyhow::anyhow!("QEMU_MAPPED_EXECUTABLE_EXPECTED_DIGEST_INVALID"))
    }

    fn dictionary_value(dictionary: CfDictionaryRefV2, key: CfTypeRefV2) -> CfTypeRefV2 {
        unsafe { CFDictionaryGetValue(dictionary, key) }
    }

    fn copy_number_i32(value: CfTypeRefV2, error: &'static str) -> Result<i32> {
        if value.is_null() || unsafe { CFGetTypeID(value) } != unsafe { CFNumberGetTypeID() } {
            bail!(error);
        }
        let mut output = 0i32;
        if unsafe {
            CFNumberGetValue(
                value.cast(),
                K_CF_NUMBER_SINT32_TYPE_V2,
                (&mut output as *mut i32).cast(),
            )
        } == 0
        {
            bail!(error);
        }
        Ok(output)
    }

    fn copy_data(value: CfTypeRefV2, error: &'static str) -> Result<Vec<u8>> {
        if value.is_null() || unsafe { CFGetTypeID(value) } != unsafe { CFDataGetTypeID() } {
            bail!(error);
        }
        let length = unsafe { CFDataGetLength(value.cast()) };
        if !(1..=MAX_CODE_HASH_BYTES_V2).contains(&length) {
            bail!(error);
        }
        let bytes = unsafe { CFDataGetBytePtr(value.cast()) };
        if bytes.is_null() {
            bail!(error);
        }
        Ok(unsafe { std::slice::from_raw_parts(bytes, length as usize) }.to_vec())
    }

    fn copy_chosen_code_hash(dictionary: CfDictionaryRefV2) -> Result<CodeHashV2> {
        let algorithm = copy_number_i32(
            dictionary_value(dictionary, unsafe { kSecCodeInfoDigestAlgorithm }),
            "QEMU_MAPPED_EXECUTABLE_CODE_HASH_ALGORITHM_INVALID",
        )?;
        if algorithm <= 0 {
            bail!("QEMU_MAPPED_EXECUTABLE_CODE_HASH_ALGORITHM_INVALID");
        }
        let bytes = copy_data(
            dictionary_value(dictionary, unsafe { kSecCodeInfoUnique }),
            "QEMU_MAPPED_EXECUTABLE_CODE_HASH_INVALID",
        )?;
        Ok(CodeHashV2 { algorithm, bytes })
    }

    fn copy_static_code_hashes(descriptor: RawFd) -> Result<Vec<CodeHashV2>> {
        let descriptor_path = format!("/dev/fd/{descriptor}");
        let path_length = isize::try_from(descriptor_path.len())
            .context("QEMU_MAPPED_EXECUTABLE_DESCRIPTOR_PATH_OVERFLOW")?;
        let url = CreatedCfV2::require(
            unsafe {
                CFURLCreateFromFileSystemRepresentation(
                    std::ptr::null(),
                    descriptor_path.as_ptr(),
                    path_length,
                    0,
                )
            },
            "QEMU_MAPPED_EXECUTABLE_STATIC_URL_CREATE_FAILED",
        )?;
        let mut static_code = std::ptr::null();
        let status =
            unsafe { SecStaticCodeCreateWithPath(url.as_ptr().cast(), 0, &mut static_code) };
        if status != 0 || static_code.is_null() {
            bail!("QEMU_MAPPED_EXECUTABLE_STATIC_CODE_CREATE_FAILED:{status}");
        }
        let static_code = CreatedCfV2::require(
            static_code,
            "QEMU_MAPPED_EXECUTABLE_STATIC_CODE_CREATE_FAILED",
        )?;
        let status = unsafe {
            SecStaticCodeCheckValidity(
                static_code.as_ptr().cast(),
                K_SEC_CS_STRICT_VALIDATE_V2 | K_SEC_CS_CHECK_ALL_ARCHITECTURES_V2,
                std::ptr::null(),
            )
        };
        if status != 0 {
            bail!("QEMU_MAPPED_EXECUTABLE_STATIC_CODE_INVALID:{status}");
        }
        let mut information = std::ptr::null();
        let status = unsafe {
            SecCodeCopySigningInformation(
                static_code.as_ptr().cast(),
                K_SEC_CS_SIGNING_INFORMATION_V2,
                &mut information,
            )
        };
        if status != 0 || information.is_null() {
            bail!("QEMU_MAPPED_EXECUTABLE_STATIC_CODE_INFO_FAILED:{status}");
        }
        let information = CreatedCfV2::require(
            information,
            "QEMU_MAPPED_EXECUTABLE_STATIC_CODE_INFO_FAILED",
        )?;
        let hashes = dictionary_value(information.as_ptr().cast(), unsafe { kSecCodeInfoCdHashes });
        let algorithms = dictionary_value(information.as_ptr().cast(), unsafe {
            kSecCodeInfoDigestAlgorithms
        });
        if hashes.is_null()
            || algorithms.is_null()
            || unsafe { CFGetTypeID(hashes) } != unsafe { CFArrayGetTypeID() }
            || unsafe { CFGetTypeID(algorithms) } != unsafe { CFArrayGetTypeID() }
        {
            bail!("QEMU_MAPPED_EXECUTABLE_STATIC_CODE_HASH_ARRAY_INVALID");
        }
        let count = unsafe { CFArrayGetCount(hashes.cast()) };
        if !(1..=MAX_CODE_HASHES_V2).contains(&count)
            || unsafe { CFArrayGetCount(algorithms.cast()) } != count
        {
            bail!("QEMU_MAPPED_EXECUTABLE_STATIC_CODE_HASH_ARRAY_INVALID");
        }
        let chosen = copy_chosen_code_hash(information.as_ptr().cast())?;
        let mut output = Vec::with_capacity(count as usize);
        let mut chosen_observed = false;
        for index in 0..count {
            let algorithm = copy_number_i32(
                unsafe { CFArrayGetValueAtIndex(algorithms.cast(), index) },
                "QEMU_MAPPED_EXECUTABLE_STATIC_CODE_HASH_ALGORITHM_INVALID",
            )?;
            if algorithm <= 0 {
                bail!("QEMU_MAPPED_EXECUTABLE_STATIC_CODE_HASH_ALGORITHM_INVALID");
            }
            let bytes = copy_data(
                unsafe { CFArrayGetValueAtIndex(hashes.cast(), index) },
                "QEMU_MAPPED_EXECUTABLE_STATIC_CODE_HASH_INVALID",
            )?;
            chosen_observed |=
                algorithm == chosen.algorithm && constant_time_bytes_equal(&bytes, &chosen.bytes);
            output.push(CodeHashV2 { algorithm, bytes });
        }
        if !chosen_observed {
            bail!("QEMU_MAPPED_EXECUTABLE_STATIC_CHOSEN_CODE_HASH_MISSING");
        }
        output.sort_by(|left, right| match left.algorithm.cmp(&right.algorithm) {
            Ordering::Equal => left.bytes.cmp(&right.bytes),
            order => order,
        });
        if output.windows(2).any(|pair| pair[0] == pair[1]) {
            bail!("QEMU_MAPPED_EXECUTABLE_STATIC_CODE_HASH_DUPLICATED");
        }
        Ok(output)
    }

    fn copy_dynamic_code(token: &AuditTokenV2) -> Result<CreatedCfV2> {
        let token_data = CreatedCfV2::require(
            unsafe {
                CFDataCreate(
                    std::ptr::null(),
                    token.words.as_ptr().cast(),
                    std::mem::size_of::<AuditTokenV2>() as isize,
                )
            },
            "QEMU_MAPPED_EXECUTABLE_AUDIT_DATA_CREATE_FAILED",
        )?;
        let keys = [unsafe { kSecGuestAttributeAudit }];
        let values = [token_data.as_ptr()];
        let attributes = CreatedCfV2::require(
            unsafe {
                CFDictionaryCreate(
                    std::ptr::null(),
                    keys.as_ptr(),
                    values.as_ptr(),
                    1,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                )
            },
            "QEMU_MAPPED_EXECUTABLE_AUDIT_DICTIONARY_CREATE_FAILED",
        )?;
        let mut dynamic_code = std::ptr::null();
        let status = unsafe {
            SecCodeCopyGuestWithAttributes(
                std::ptr::null(),
                attributes.as_ptr().cast(),
                0,
                &mut dynamic_code,
            )
        };
        if status != 0 || dynamic_code.is_null() {
            bail!("QEMU_MAPPED_EXECUTABLE_DYNAMIC_CODE_CREATE_FAILED:{status}");
        }
        CreatedCfV2::require(
            dynamic_code,
            "QEMU_MAPPED_EXECUTABLE_DYNAMIC_CODE_CREATE_FAILED",
        )
    }

    fn observe_dynamic_code(dynamic_code: &CreatedCfV2) -> Result<CodeHashV2> {
        let status = unsafe {
            SecCodeCheckValidity(
                dynamic_code.as_ptr().cast(),
                K_SEC_CS_STRICT_VALIDATE_V2,
                std::ptr::null(),
            )
        };
        if status != 0 {
            bail!("QEMU_MAPPED_EXECUTABLE_DYNAMIC_CODE_INVALID:{status}");
        }
        let mut information = std::ptr::null();
        let status = unsafe {
            SecCodeCopySigningInformation(
                dynamic_code.as_ptr().cast(),
                K_SEC_CS_SIGNING_INFORMATION_V2 | K_SEC_CS_DYNAMIC_INFORMATION_V2,
                &mut information,
            )
        };
        if status != 0 || information.is_null() {
            bail!("QEMU_MAPPED_EXECUTABLE_DYNAMIC_CODE_INFO_FAILED:{status}");
        }
        let information = CreatedCfV2::require(
            information,
            "QEMU_MAPPED_EXECUTABLE_DYNAMIC_CODE_INFO_FAILED",
        )?;
        let status_value = copy_number_i32(
            dictionary_value(information.as_ptr().cast(), unsafe { kSecCodeInfoStatus }),
            "QEMU_MAPPED_EXECUTABLE_DYNAMIC_STATUS_INVALID",
        )? as u32;
        if status_value & K_SEC_CODE_STATUS_VALID_V2 == 0
            || status_value & K_SEC_CODE_STATUS_DEBUGGED_V2 != 0
        {
            bail!("QEMU_MAPPED_EXECUTABLE_DYNAMIC_STATUS_INVALID");
        }
        copy_chosen_code_hash(information.as_ptr().cast())
    }

    fn dynamic_hash_matches_static(dynamic: &CodeHashV2, static_hashes: &[CodeHashV2]) -> bool {
        let mut matched = 0u8;
        for candidate in static_hashes {
            let algorithm_match = u8::from(candidate.algorithm == dynamic.algorithm);
            let length_match = u8::from(candidate.bytes.len() == dynamic.bytes.len());
            let bytes_match = u8::from(constant_time_bytes_equal(&candidate.bytes, &dynamic.bytes));
            matched |= algorithm_match & length_match & bytes_match;
        }
        matched == 1
    }

    fn observe_process_state(process_id: u32) -> Result<(ProcessStartV2, u32)> {
        let pid =
            libc::pid_t::try_from(process_id).context("QEMU_MAPPED_EXECUTABLE_PID_OVERFLOW")?;
        let mut information = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let expected_size = std::mem::size_of::<libc::proc_bsdinfo>();
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                information.as_mut_ptr().cast(),
                i32::try_from(expected_size)
                    .expect("proc_bsdinfo has a bounded platform-defined size"),
            )
        };
        if usize::try_from(read).ok() != Some(expected_size) {
            bail!("QEMU_MAPPED_EXECUTABLE_PROCESS_START_UNAVAILABLE:{read}");
        }
        let information = unsafe { information.assume_init() };
        if information.pbi_pid != process_id
            || information.pbi_ppid != std::process::id()
            || information.pbi_start_tvsec == 0 && information.pbi_start_tvusec == 0
        {
            bail!("QEMU_MAPPED_EXECUTABLE_PROCESS_START_INVALID");
        }
        Ok((
            ProcessStartV2 {
                process_id,
                parent_process_id: information.pbi_ppid,
                seconds: information.pbi_start_tvsec,
                microseconds: information.pbi_start_tvusec,
            },
            information.pbi_status,
        ))
    }

    #[cfg(test)]
    fn observe_process_start(process_id: u32) -> Result<ProcessStartV2> {
        observe_process_state(process_id).map(|(start, _status)| start)
    }

    fn capture_audit_token(process_id: u32) -> Result<AuditTokenV2> {
        let pid =
            libc::pid_t::try_from(process_id).context("QEMU_MAPPED_EXECUTABLE_PID_OVERFLOW")?;
        let mut task_name = libc::MACH_PORT_NULL as libc::mach_port_t;
        let status = unsafe { task_name_for_pid(mach_task_self_, pid, &mut task_name) };
        if status != libc::KERN_SUCCESS || task_name == libc::MACH_PORT_NULL as libc::mach_port_t {
            bail!("QEMU_MAPPED_EXECUTABLE_TASK_NAME_UNAVAILABLE:{status}");
        }
        let task_name = TaskNameV2(task_name);
        let mut token = AuditTokenV2 { words: [0; 8] };
        let mut count = TASK_AUDIT_TOKEN_COUNT_V2;
        let status = unsafe {
            libc::task_info(
                task_name.0,
                TASK_AUDIT_TOKEN_V2,
                token.words.as_mut_ptr().cast(),
                &mut count,
            )
        };
        if status != libc::KERN_SUCCESS || count != TASK_AUDIT_TOKEN_COUNT_V2 {
            bail!("QEMU_MAPPED_EXECUTABLE_AUDIT_TOKEN_UNAVAILABLE:{status}:{count}");
        }
        let observed_pid = unsafe { audit_token_to_pid(token) };
        let pidversion = unsafe { audit_token_to_pidversion(token) };
        if observed_pid != pid || pidversion <= 0 {
            bail!("QEMU_MAPPED_EXECUTABLE_AUDIT_TOKEN_IDENTITY_INVALID");
        }
        Ok(token)
    }

    fn stop_direct_child(
        process_id: u32,
        mut audit_token: AuditTokenV2,
    ) -> Result<(StoppedProcessV2, ProcessStartV2)> {
        if unsafe { proc_signal_with_audittoken(&mut audit_token, libc::SIGSTOP) } != 0 {
            return Err(io::Error::last_os_error()).context("QEMU_MAPPED_EXECUTABLE_STOP_FAILED");
        }
        let stopped = StoppedProcessV2::new(audit_token);
        let deadline = Instant::now() + QEMU_STOP_TIMEOUT_V2;
        loop {
            // Do not call `waitpid`: terminal status belongs exclusively to
            // `QemuChild`'s `Child` slot. `proc_pidinfo`
            // observes SSTOP without consuming a stop or terminal event.
            let (start, status) = observe_process_state(process_id)?;
            if status == MACOS_PROCESS_STATUS_STOPPED_V2 {
                return Ok((stopped, start));
            }
            if Instant::now() >= deadline {
                bail!("QEMU_MAPPED_EXECUTABLE_STOP_TIMED_OUT");
            }
            std::thread::sleep(QEMU_STOP_POLL_V2);
        }
    }

    impl RetainedExpectedExecutableV2 {
        fn prepare(expected: &QemuExecutableIdentity) -> Result<Self> {
            if !expected.path.is_absolute()
                || expected.uid != unsafe { libc::geteuid() }
                || expected.link_count != 1
                || expected.len == 0
                || expected.len > QEMU_EXECUTABLE_MAX_BYTES_V2
                || expected.mode == 0
                || expected.mode > 0o777
                || expected.mode & 0o022 != 0
                || expected.mode & 0o100 == 0
            {
                bail!("QEMU_MAPPED_EXECUTABLE_EXPECTED_IDENTITY_INVALID");
            }
            let expected_sha256 = decode_expected_sha256(&expected.sha256)?;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
                .open(&expected.path)
                .context("QEMU_MAPPED_EXECUTABLE_RETAIN_FAILED")?;
            let duplicated = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 200) };
            if duplicated < 0 {
                return Err(io::Error::last_os_error())
                    .context("QEMU_MAPPED_EXECUTABLE_PRIVATE_FD_DUPLICATE_FAILED");
            }
            let descriptor = unsafe { OwnedFd::from_raw_fd(duplicated) };
            drop(file);
            let descriptor_number = descriptor.as_raw_fd();
            let descriptor_flags = unsafe { libc::fcntl(descriptor_number, libc::F_GETFD) };
            let status_flags = unsafe { libc::fcntl(descriptor_number, libc::F_GETFL) };
            if descriptor_flags < 0
                || descriptor_flags & libc::FD_CLOEXEC == 0
                || status_flags < 0
                || status_flags & libc::O_ACCMODE != libc::O_RDONLY
            {
                bail!("QEMU_MAPPED_EXECUTABLE_RETAINED_FD_CUSTODY_INVALID");
            }
            let before = stat_descriptor(descriptor_number)?;
            let (digest, length) =
                hash_descriptor_sha256(descriptor_number, QEMU_EXECUTABLE_MAX_BYTES_V2)?;
            let static_code_hashes = copy_static_code_hashes(descriptor_number)?;
            let after = stat_descriptor(descriptor_number)?;
            if !expected_metadata_matches(expected, &before)
                || !expected_metadata_matches(expected, &after)
                || length != expected.len
                || !constant_time_bytes_equal(&digest, &expected_sha256)
            {
                bail!("QEMU_MAPPED_EXECUTABLE_RETAINED_IDENTITY_INVALID");
            }
            Ok(Self {
                descriptor,
                expected: expected.clone(),
                expected_sha256,
                static_code_hashes,
            })
        }

        fn revalidate(&self) -> Result<()> {
            let descriptor = self.descriptor.as_raw_fd();
            let before = stat_descriptor(descriptor)?;
            let (digest, length) =
                hash_descriptor_sha256(descriptor, QEMU_EXECUTABLE_MAX_BYTES_V2)?;
            let after = stat_descriptor(descriptor)?;
            if !expected_metadata_matches(&self.expected, &before)
                || !expected_metadata_matches(&self.expected, &after)
                || length != self.expected.len
                || !constant_time_bytes_equal(&digest, &self.expected_sha256)
            {
                bail!("QEMU_MAPPED_EXECUTABLE_RETAINED_IDENTITY_DRIFT");
            }
            Ok(())
        }
    }

    impl QemuMappedExecutableVerifierV2 {
        pub(crate) fn prepare(expected: &QemuExecutableIdentity) -> Result<Self> {
            Ok(Self {
                retained: RetainedExpectedExecutableV2::prepare(expected)?,
            })
        }

        pub(crate) fn verify_and_hold_stopped(
            &self,
            process_id: u32,
            expected_process_start_identity: &str,
        ) -> Result<VerifiedStoppedQemuExecutableV2> {
            if process_id == 0 || expected_process_start_identity.is_empty() {
                bail!("QEMU_MAPPED_EXECUTABLE_PROCESS_IDENTITY_INVALID");
            }
            let (before_stop, before_status) = observe_process_state(process_id)?;
            if before_stop.exact_identity() != expected_process_start_identity
                || before_status == MACOS_PROCESS_STATUS_STOPPED_V2
            {
                bail!("QEMU_MAPPED_EXECUTABLE_PROCESS_START_MISMATCH");
            }
            let audit_token = capture_audit_token(process_id)?;
            let (stopped, stopped_start) = stop_direct_child(process_id, audit_token)?;
            if stopped_start != before_stop {
                bail!("QEMU_MAPPED_EXECUTABLE_PROCESS_START_DRIFT");
            }
            let dynamic_code = copy_dynamic_code(&audit_token)?;
            let dynamic_identity = observe_dynamic_code(&dynamic_code)?;
            if !dynamic_hash_matches_static(&dynamic_identity, &self.retained.static_code_hashes) {
                #[cfg(test)]
                {
                    use std::io::Write as _;
                    let static_hashes: Vec<_> = self
                        .retained
                        .static_code_hashes
                        .iter()
                        .map(|hash| (hash.algorithm, hex::encode(&hash.bytes)))
                        .collect();
                    let _ = writeln!(
                        std::io::stderr().lock(),
                        "QEMU_MAPPED_EXECUTABLE_TEST_HASH_MISMATCH pid={process_id} static={static_hashes:?} dynamic_algorithm={} dynamic_hash={}",
                        dynamic_identity.algorithm,
                        hex::encode(&dynamic_identity.bytes),
                    );
                }
                bail!("QEMU_MAPPED_EXECUTABLE_DYNAMIC_CODE_HASH_MISMATCH");
            }
            self.retained.revalidate()?;

            // Repeat every kernel/Security observation while the process is
            // still stopped.  This rejects PID reuse, exec/pidversion drift,
            // task-port substitution, and mutable-vnode races before serial
            // runtime publication.
            let repeated_token = capture_audit_token(process_id)?;
            if !audit_tokens_equal(&audit_token, &repeated_token) {
                bail!("QEMU_MAPPED_EXECUTABLE_AUDIT_TOKEN_DRIFT");
            }
            let repeated_dynamic_identity = observe_dynamic_code(&dynamic_code)?;
            if dynamic_identity.algorithm != repeated_dynamic_identity.algorithm
                || !constant_time_bytes_equal(
                    &dynamic_identity.bytes,
                    &repeated_dynamic_identity.bytes,
                )
                || !dynamic_hash_matches_static(
                    &repeated_dynamic_identity,
                    &self.retained.static_code_hashes,
                )
            {
                bail!("QEMU_MAPPED_EXECUTABLE_DYNAMIC_CODE_IDENTITY_DRIFT");
            }
            let (final_start, final_status) = observe_process_state(process_id)?;
            if final_start != stopped_start || final_status != MACOS_PROCESS_STATUS_STOPPED_V2 {
                bail!("QEMU_MAPPED_EXECUTABLE_PROCESS_START_DRIFT");
            }
            self.retained.revalidate()?;
            Ok(VerifiedStoppedQemuExecutableV2 { stopped })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::fs;
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        use std::process::{Child, Command, Stdio};

        struct ReapedFixtureChildV2(Option<Child>);

        impl ReapedFixtureChildV2 {
            fn new(child: Child) -> Self {
                Self(Some(child))
            }

            fn id(&self) -> u32 {
                self.0.as_ref().expect("fixture child is live").id()
            }

            fn stop_and_reap(&mut self) -> io::Result<()> {
                let child = self.0.as_mut().expect("fixture child is live");
                let killed = child.kill();
                child.wait()?;
                self.0 = None;
                killed
            }
        }

        impl Drop for ReapedFixtureChildV2 {
            fn drop(&mut self) {
                if let Some(child) = self.0.as_mut() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }

        fn copied_signed_fixture(source: &str) -> (tempfile::TempDir, QemuExecutableIdentity) {
            use object::macho;
            use object::read::macho::{FatArch as _, MachHeader as _, MachOFatFile32, MachOFile64};

            let native = match std::env::consts::ARCH {
                "aarch64" => (macho::CPU_TYPE_ARM64, macho::CPU_SUBTYPE_ARM64E),
                "x86_64" => (macho::CPU_TYPE_X86_64, macho::CPU_SUBTYPE_X86_64_ALL),
                architecture => panic!("unsupported signed fixture architecture: {architecture}"),
            };
            let source_bytes = fs::read(source).expect("read signed fixture source");
            // A universal system binary can default to arm64e.x1 for static
            // inspection while exec selects arm64e. Keep one explicitly chosen
            // executable slice, preserving its signed bytes without resigning.
            let slice = match object::FileKind::parse(source_bytes.as_slice())
                .expect("signed fixture Mach-O kind")
            {
                object::FileKind::MachOFat32 => {
                    let fat = MachOFatFile32::parse(source_bytes.as_slice())
                        .expect("signed fixture universal header");
                    let mut matches = fat.arches().iter().filter(|arch| {
                        (arch.cputype(), arch.cpusubtype() & !macho::CPU_SUBTYPE_MASK) == native
                    });
                    let selected = matches.next().expect("signed fixture native slice");
                    assert!(
                        matches.next().is_none(),
                        "ambiguous signed fixture native slice"
                    );
                    selected
                        .data(source_bytes.as_slice())
                        .expect("signed fixture native slice bounds")
                }
                object::FileKind::MachO64 => source_bytes.as_slice(),
                kind => panic!("unsupported signed fixture Mach-O kind: {kind:?}"),
            };
            let thin = MachOFile64::<object::Endianness>::parse(slice)
                .expect("signed fixture thin Mach-O");
            assert_eq!(
                (
                    thin.macho_header().cputype(thin.endian()),
                    thin.macho_header().cpusubtype(thin.endian()) & !macho::CPU_SUBTYPE_MASK,
                ),
                native,
                "signed fixture thin architecture must match the execution slice",
            );
            let directory = tempfile::tempdir().expect("signed fixture directory");
            let path = directory.path().join("qemu-executable.snapshot");
            fs::write(&path, slice).expect("write signed native fixture slice");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o500))
                .expect("restrict signed fixture");
            let metadata = fs::symlink_metadata(&path).expect("signed fixture metadata");
            let bytes = fs::read(&path).expect("signed fixture bytes");
            let identity = QemuExecutableIdentity {
                path,
                sha256: format!("sha256:{:x}", Sha256::digest(bytes)),
                device: metadata.dev(),
                inode: metadata.ino(),
                uid: metadata.uid(),
                mode: metadata.mode() & 0o7777,
                link_count: metadata.nlink(),
                len: metadata.len(),
                modified_ns: timestamp_ns(metadata.mtime(), metadata.mtime_nsec()),
                changed_ns: timestamp_ns(metadata.ctime(), metadata.ctime_nsec()),
            };
            (directory, identity)
        }

        #[test]
        fn constant_time_identity_comparison_rejects_any_byte_drift() {
            assert!(constant_time_bytes_equal(&[1, 2, 3, 4], &[1, 2, 3, 4]));
            assert!(!constant_time_bytes_equal(&[1, 2, 3, 4], &[1, 2, 3, 5]));
            assert!(!constant_time_bytes_equal(&[1, 2, 3], &[1, 2, 3, 0]));
        }

        #[test]
        fn direct_child_control_is_audit_token_only_and_non_reaping() {
            let _: isize = K_CF_NUMBER_SINT32_TYPE_V2;
            let source = include_str!("qemu_mapped_executable.rs");
            let pid_signal = ["libc::", "kill("].concat();
            let independent_wait = ["libc::", "waitpid("].concat();
            assert!(!source.contains(pid_signal.as_str()));
            assert!(!source.contains(independent_wait.as_str()));

            let verifier = source
                .split_once("pub(crate) fn verify_and_hold_stopped(")
                .map(|(_, body)| body)
                .expect("verifier source");
            let capture = verifier
                .find("let audit_token = capture_audit_token(process_id)?;")
                .expect("audit token capture");
            let stop = verifier
                .find("stop_direct_child(process_id, audit_token)?")
                .expect("audit-token stop");
            assert!(capture < stop);

            let stop_body = source
                .split_once("fn stop_direct_child(")
                .and_then(|(_, body)| body.split_once("impl RetainedExpectedExecutableV2"))
                .map(|(body, _)| body)
                .expect("stop implementation source");
            assert!(stop_body.contains("proc_signal_with_audittoken"));
            assert!(stop_body.contains("observe_process_state"));
        }

        #[test]
        fn dynamic_main_code_must_match_retained_snapshot() {
            let (_directory, expected) = copied_signed_fixture("/bin/sleep");
            let verifier = QemuMappedExecutableVerifierV2::prepare(&expected)
                .expect("retain signed executable identity");
            let mut child = ReapedFixtureChildV2::new(
                Command::new(&expected.path)
                    .arg("30")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn expected main executable"),
            );
            let process_start = observe_process_start(child.id())
                .expect("observe expected process start")
                .exact_identity();
            verifier
                .verify_and_hold_stopped(child.id(), &process_start)
                .expect("bind exact dynamic main code")
                .resume()
                .expect("resume exact child");
            child
                .stop_and_reap()
                .expect("stop and reap expected fixture");

            let mut decoy = ReapedFixtureChildV2::new(
                Command::new("/usr/bin/yes")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn wrong main executable"),
            );
            let process_start = observe_process_start(decoy.id())
                .expect("observe decoy process start")
                .exact_identity();
            let error = verifier
                .verify_and_hold_stopped(decoy.id(), &process_start)
                .expect_err("an unrelated main executable must fail closed");
            assert!(error.to_string().contains("DYNAMIC_CODE_HASH_MISMATCH"));
            decoy.stop_and_reap().expect("stop and reap decoy fixture");
        }
    }
}

#[cfg(target_vendor = "apple")]
pub(super) use macos::QemuMappedExecutableVerifierV2;

#[cfg(not(target_vendor = "apple"))]
pub(super) struct QemuMappedExecutableVerifierV2;

#[cfg(not(target_vendor = "apple"))]
pub(super) struct VerifiedStoppedQemuExecutableV2;

#[cfg(not(target_vendor = "apple"))]
impl QemuMappedExecutableVerifierV2 {
    pub(super) fn prepare(_expected: &QemuExecutableIdentity) -> Result<Self> {
        bail!("QEMU_MAPPED_EXECUTABLE_OBSERVATION_UNSUPPORTED_HOST")
    }

    pub(super) fn verify_and_hold_stopped(
        &self,
        _process_id: u32,
        _expected_process_start_identity: &str,
    ) -> Result<VerifiedStoppedQemuExecutableV2> {
        bail!("QEMU_MAPPED_EXECUTABLE_OBSERVATION_UNSUPPORTED_HOST")
    }
}

#[cfg(not(target_vendor = "apple"))]
impl VerifiedStoppedQemuExecutableV2 {
    pub(super) fn resume(self) -> Result<()> {
        bail!("QEMU_MAPPED_EXECUTABLE_OBSERVATION_UNSUPPORTED_HOST")
    }
}

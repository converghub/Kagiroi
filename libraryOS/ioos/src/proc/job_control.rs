// ---- Job control (userland table, v0) ---------------------------------------

const JOB_TABLE_MAX: usize = 128;

#[derive(Clone, Copy)]
struct JobEntry {
    pid: u32,
    pgid: u32,
    sid: u32,
    used: bool,
}

impl JobEntry {
    const fn empty() -> Self {
        Self {
            pid: 0,
            pgid: 0,
            sid: 0,
            used: false,
        }
    }
}

struct JobTable {
    entries: [JobEntry; JOB_TABLE_MAX],
}

impl JobTable {
    const fn new() -> Self {
        Self {
            entries: [JobEntry::empty(); JOB_TABLE_MAX],
        }
    }

    fn insert(&mut self, pid: u32) -> Result<&mut JobEntry> {
        if let Some(idx) = self.entries.iter().position(|e| e.used && e.pid == pid) {
            return Ok(&mut self.entries[idx]);
        }
        if let Some(idx) = self.entries.iter().position(|e| !e.used) {
            self.entries[idx] = JobEntry {
                pid,
                pgid: pid,
                sid: pid,
                used: true,
            };
            return Ok(&mut self.entries[idx]);
        }
        Err(Error::IOError)
    }
}

static JOB_TABLE: Mutex<JobTable> = Mutex::new(JobTable::new());

fn job_register(pid: u32) {
    let mut table = JOB_TABLE.lock();
    let _ = table.insert(pid);
}

fn job_setpgid(pid: u32, pgid: u32) -> Result<()> {
    let mut table = JOB_TABLE.lock();
    let entry = table.insert(pid)?;
    entry.pgid = pgid;
    Ok(())
}

fn job_getpgid(pid: u32) -> Result<u32> {
    let mut table = JOB_TABLE.lock();
    let entry = table.insert(pid)?;
    Ok(entry.pgid)
}

fn job_setsid(pid: u32) -> Result<u32> {
    let mut table = JOB_TABLE.lock();
    let entry = table.insert(pid)?;
    entry.sid = pid;
    entry.pgid = pid;
    Ok(entry.sid)
}


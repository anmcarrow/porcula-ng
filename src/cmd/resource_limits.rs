#[cfg(any(target_os = "linux", test))]
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy)]
enum CgroupVersion {
    V1,
    V2,
}

#[cfg(any(target_os = "linux", test))]
fn unescape_mount_path(path: &str) -> String {
    path.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

#[cfg(any(target_os = "linux", test))]
fn cgroup_mounts(cgroups: &str, mounts: &str) -> Vec<(CgroupVersion, PathBuf, PathBuf)> {
    let mut result = Vec::new();
    for line in cgroups.lines() {
        let mut fields = line.splitn(3, ':');
        let _ = fields.next();
        let controllers = fields.next().unwrap_or_default();
        let path = fields.next().unwrap_or_default();
        let version = if controllers.is_empty() {
            CgroupVersion::V2
        } else if controllers
            .split(',')
            .any(|controller| controller == "memory")
        {
            CgroupVersion::V1
        } else {
            continue;
        };
        for mount in mounts.lines() {
            let Some((before, after)) = mount.split_once(" - ") else {
                continue;
            };
            let mut filesystem = after.split_whitespace();
            let fs_type = filesystem.next().unwrap_or_default();
            let _source = filesystem.next();
            let options = filesystem.next().unwrap_or_default();
            let matches = match version {
                CgroupVersion::V2 => fs_type == "cgroup2",
                CgroupVersion::V1 => {
                    fs_type == "cgroup" && options.split(',').any(|item| item == "memory")
                }
            };
            if !matches {
                continue;
            }
            let fields: Vec<&str> = before.split_whitespace().collect();
            if fields.len() < 5 {
                continue;
            }
            let root = unescape_mount_path(fields[3]);
            let mountpoint = PathBuf::from(unescape_mount_path(fields[4]));
            let relative = match Path::new(path).strip_prefix(&root) {
                Ok(relative) => relative,
                Err(_) if path == "/" => Path::new(""),
                Err(_) => continue,
            };
            result.push((version, mountpoint.clone(), mountpoint.join(relative)));
        }
    }
    result
}

#[cfg(any(target_os = "linux", test))]
fn hierarchy_headroom(version: CgroupVersion, mount: &Path, current: &Path) -> Option<u64> {
    let (limit_name, usage_name) = match version {
        CgroupVersion::V1 => ("memory.limit_in_bytes", "memory.usage_in_bytes"),
        CgroupVersion::V2 => ("memory.max", "memory.current"),
    };
    let mut headroom: Option<u64> = None;
    let mut path = current;
    loop {
        let limit = std::fs::read_to_string(path.join(limit_name))
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok());
        let usage = std::fs::read_to_string(path.join(usage_name))
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok());
        if let (Some(limit), Some(usage)) = (limit, usage) {
            let remaining = limit.saturating_sub(usage);
            headroom = Some(headroom.map_or(remaining, |previous| previous.min(remaining)));
        }
        if path == mount {
            break;
        }
        path = match path.parent() {
            Some(parent) if parent.starts_with(mount) => parent,
            _ => break,
        };
    }
    headroom
}

#[cfg(target_os = "linux")]
pub fn available_memory(system_free: u64) -> u64 {
    let cgroups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    cgroup_mounts(&cgroups, &mounts)
        .into_iter()
        .filter_map(|(version, mount, path)| hierarchy_headroom(version, &mount, &path))
        .fold(system_free, u64::min)
}

#[cfg(not(target_os = "linux"))]
pub fn available_memory(system_free: u64) -> u64 {
    system_free
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_v1_and_v2_cgroup_mounts() {
        let mounts = "1 0 0:1 /parent /sys/fs/cgroup rw - cgroup2 cgroup rw\n\
                      2 0 0:2 / /sys/memory rw - cgroup cgroup rw,memory\n";
        let result = cgroup_mounts("0::/parent/child\n5:memory:/work\n", mounts);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].2, Path::new("/sys/fs/cgroup/child"));
        assert_eq!(result[1].2, Path::new("/sys/memory/work"));
        let namespaced = cgroup_mounts("0::/\n", mounts);
        assert_eq!(namespaced[0].2, Path::new("/sys/fs/cgroup"));
    }

    #[test]
    fn takes_tightest_ancestor_headroom() {
        let dir = std::env::temp_dir().join(format!(
            "porcula-cgroup-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let child = dir.join("child");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(dir.join("memory.max"), "1000").unwrap();
        std::fs::write(dir.join("memory.current"), "700").unwrap();
        std::fs::write(child.join("memory.max"), "900").unwrap();
        std::fs::write(child.join("memory.current"), "400").unwrap();
        assert_eq!(
            hierarchy_headroom(CgroupVersion::V2, &dir, &child),
            Some(300)
        );
        std::fs::write(dir.join("memory.max"), "max").unwrap();
        assert_eq!(
            hierarchy_headroom(CgroupVersion::V2, &dir, &child),
            Some(500)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

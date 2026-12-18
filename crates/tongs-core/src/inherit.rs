// WHY: a child gets every descriptor without close-on-exec, and those a process was started with have none (issue #45);
// a host calls this once at its start, before a thread or a child, and its own reads of them go on.
pub fn mark_inherited_descriptors() {
    close_fds::set_fds_cloexec_threadsafe(3, &[]);
}

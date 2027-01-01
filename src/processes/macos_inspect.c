#ifdef __APPLE__

#include <arpa/inet.h>
#include <libproc.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/proc_info.h>

typedef void (*hexu_ui_path_cb)(void *ctx, const char *path);
typedef void (*hexu_ui_conn_cb)(void *ctx, const char *remote_ip, uint16_t remote_port);

static int is_scratch_path(const char *path) {
    if (!path || path[0] == '\0') {
        return 0;
    }
    if (strncmp(path, "/tmp/", 5) == 0 || strncmp(path, "/private/tmp/", 13) == 0) {
        return 1;
    }
    return strstr(path, "/.scratch/") != NULL;
}

/*
 * Inspects a macOS process using libproc:
 * - Writes thread count into `threads_out` (if non-NULL) via PROC_PIDTASKINFO.
 * - Writes total open file descriptor count into `open_fds_out` (if non-NULL).
 * - Writes TCP LISTEN ports into `ports_out` (up to `ports_cap`) and returns the count written.
 * - Invokes `conn_cb` for active non-listening TCP sockets with a non-zero remote port (up to 12).
 * - Invokes `path_cb` for open vnodes under `/tmp/`, `/private/tmp/`, or `/.scratch/` (up to 32).
 */
size_t hexu_ui_macos_inspect_pid_fds(
    int32_t pid,
    uint32_t *threads_out,
    uint32_t *open_fds_out,
    uint16_t *ports_out,
    size_t ports_cap,
    hexu_ui_conn_cb conn_cb,
    void *conn_ctx,
    hexu_ui_path_cb path_cb,
    void *path_ctx
) {
    if (threads_out) {
        *threads_out = 0;
    }
    if (open_fds_out) {
        *open_fds_out = 0;
    }
    if (pid <= 0) {
        return 0;
    }
    if (threads_out) {
        struct proc_taskinfo tinfo;
        int tsz = proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &tinfo, (int)sizeof(tinfo));
        if (tsz == (int)sizeof(tinfo) && tinfo.pti_threadnum > 0) {
            *threads_out = (uint32_t)tinfo.pti_threadnum;
        }
    }
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, NULL, 0);
    if (bytes <= 0) {
        return 0;
    }
    if (open_fds_out) {
        *open_fds_out = (uint32_t)((size_t)bytes / (size_t)PROC_PIDLISTFD_SIZE);
    }
    size_t max_bytes = (size_t)PROC_PIDLISTFD_SIZE * 1024;
    if ((size_t)bytes > max_bytes) {
        bytes = (int)max_bytes;
    }
    struct proc_fdinfo *fds = (struct proc_fdinfo *)malloc((size_t)bytes);
    if (!fds) {
        return 0;
    }
    int actual = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, bytes);
    size_t port_count = 0;
    size_t conn_count = 0;
    size_t path_count = 0;
    if (actual > 0) {
        size_t n = (size_t)actual / (size_t)PROC_PIDLISTFD_SIZE;
        if (open_fds_out && (size_t)bytes < max_bytes) {
            *open_fds_out = (uint32_t)n;
        }
        for (size_t i = 0; i < n; i++) {
            uint32_t fdtype = fds[i].proc_fdtype;
            int32_t fd = fds[i].proc_fd;
            int want_port = ports_out && port_count < ports_cap;
            int want_conn = conn_cb && conn_count < 12;
            if (fdtype == PROX_FDTYPE_SOCKET && (want_port || want_conn)) {
                struct socket_fdinfo sinfo;
                int sz = proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, &sinfo, (int)sizeof(sinfo));
                if (sz == (int)sizeof(sinfo) && sinfo.psi.soi_kind == SOCKINFO_TCP) {
                    const struct tcp_sockinfo *tcp = &sinfo.psi.soi_proto.pri_tcp;
                    if (tcp->tcpsi_state == TSI_S_LISTEN) {
                        if (want_port) {
                            uint16_t port = ntohs((uint16_t)tcp->tcpsi_ini.insi_lport);
                            if (port > 0) {
                                ports_out[port_count++] = port;
                            }
                        }
                    } else if (want_conn && tcp->tcpsi_state != TSI_S_CLOSED) {
                        uint16_t rport = ntohs((uint16_t)tcp->tcpsi_ini.insi_fport);
                        if (rport > 0) {
                            char addr_buf[INET6_ADDRSTRLEN];
                            const char *ok = NULL;
                            if ((tcp->tcpsi_ini.insi_vflag & INI_IPV6) != 0) {
                                ok = inet_ntop(
                                    AF_INET6,
                                    &tcp->tcpsi_ini.insi_faddr.ina_6,
                                    addr_buf,
                                    (socklen_t)sizeof(addr_buf)
                                );
                            } else if ((tcp->tcpsi_ini.insi_vflag & INI_IPV4) != 0) {
                                ok = inet_ntop(
                                    AF_INET,
                                    &tcp->tcpsi_ini.insi_faddr.ina_46.i46a_addr4,
                                    addr_buf,
                                    (socklen_t)sizeof(addr_buf)
                                );
                            }
                            if (ok) {
                                conn_cb(conn_ctx, addr_buf, rport);
                                conn_count++;
                            }
                        }
                    }
                }
            } else if (fdtype == PROX_FDTYPE_VNODE && path_cb && path_count < 32) {
                struct vnode_fdinfowithpath vinfo;
                int sz = proc_pidfdinfo(pid, fd, PROC_PIDFDVNODEPATHINFO, &vinfo, (int)sizeof(vinfo));
                if (sz == (int)sizeof(vinfo)) {
                    vinfo.pvip.vip_path[sizeof(vinfo.pvip.vip_path) - 1] = '\0';
                    if (is_scratch_path(vinfo.pvip.vip_path)) {
                        path_cb(path_ctx, vinfo.pvip.vip_path);
                        path_count++;
                    }
                }
            }
        }
    }
    free(fds);
    return port_count;
}

#endif

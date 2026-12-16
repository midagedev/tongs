#!/bin/sh
# In-container resource sampler (POSIX sh + awk, no python): one JSON line every $2 seconds (default 2) to $3 (default /logs/agent/resmon.jsonl).
#   resmon.sh TOKEN [SEC] [OUT]
# cg_*: the container's own cgroup v2 (harness + every tool the model starts: what the 2 GB limit sees); mem_peak is the kernel's high-water mark
#       and includes page cache, so anon_kb (memory.stat anon) is the number to compare with a harness's RSS.
# cg_oom_kill / cg_mem_max_hits: memory.events counters of the container's cgroup (OOM kills; times the memory limit was hit): evidence for 'an OOM kill of a harness is a result'.
# tree_*: the process tree of the first process whose command line contains TOKEN (the harness root), by /proc: RSS kB, utime+stime clock ticks, count.
T=$1; SEC=${2:-2}; OUT=${3:-/logs/agent/resmon.jsonl}
CG=/sys/fs/cgroup
rd() { [ -r "$1" ] && cat "$1" || echo null; }
while :; do
  ts=$(date +%s.%N 2>/dev/null || date +%s)
  anon=$(awk '$1=="anon"{print $2/1024}' $CG/memory.stat 2>/dev/null); [ -n "$anon" ] || anon=null
  oomk=$(awk '$1=="oom_kill"{print $2}' $CG/memory.events 2>/dev/null); [ -n "$oomk" ] || oomk=null
  memmax=$(awk '$1=="max"{print $2}' $CG/memory.events 2>/dev/null); [ -n "$memmax" ] || memmax=null
  cpu=$(awk '$1=="usage_usec"{print $2}' $CG/cpu.stat 2>/dev/null); [ -n "$cpu" ] || cpu=null
  cands=$(grep -la -- "$T" /proc/[0-9]*/cmdline 2>/dev/null | sed 's#/proc/\([0-9]*\)/cmdline#\1#' | tr '\n' ' ')
  tree=$(awk -v cands="$cands" -v self=$$ '
    function slurp(f,  l){ l=""; getline l < f; close(f); return l }
    BEGIN{
      n0=split(cands,ca," "); for (i=1;i<=n0;i++) cand[ca[i]]=1
      cmd="ls /proc | grep -E \"^[0-9]+$\""
      while ((cmd | getline p) > 0) {
        s=slurp("/proc/" p "/stat"); if (s=="") continue
        sub(/^[0-9]+ \(.*\) /,"",s); split(s,f," ")   # f[1]=state f[2]=ppid ... f[12]=utime f[13]=stime
        ppid[p]=f[2]; tk[p]=f[12]+f[13]
        r=0; while ((getline l < ("/proc/" p "/status")) > 0) if (l ~ /^VmRSS:/) { split(l,a," "); r=a[2] } close("/proc/" p "/status"); rss[p]=r
        pids[p]=1
      }
      close(cmd)
      root=0; for (p in pids) if ((p in cand) && p!=self && ppid[p]!=self && !(ppid[p] in cand && ppid[p]!=self)) { if (root==0 || p+0<root+0) root=p }
      n=0; R=0; K=0
      if (root) for (p in pids) { q=p; hit=0; for (i=0;i<64 && q in pids;i++) { if (q==root) { hit=1; break } q=ppid[q] } if (hit) { n++; R+=rss[p]; K+=tk[p] } }
      printf "\"tree_root\":%s,\"tree_procs\":%d,\"tree_rss_kb\":%d,\"tree_ticks\":%d", (root?root:"null"), n, R, K
    }')
  printf '{"t":%s,"cg_mem_current":%s,"cg_mem_peak":%s,"cg_anon_kb":%s,"cg_cpu_usec":%s,"cg_pids":%s,"cg_oom_kill":%s,"cg_mem_max_hits":%s,%s}\n' \
    "$ts" "$(rd $CG/memory.current)" "$(rd $CG/memory.peak)" "$anon" "$cpu" "$(rd $CG/pids.current)" "$oomk" "$memmax" "$tree" >> "$OUT"
  sleep "$SEC"
done

#!/usr/bin/env nu
# tracy-gaps.nu -- leaf coverage & gap analysis for Tracy traces
#
#   nu tracy-gaps.nu <trace.tracy> [span-substring]
#
# Shows what fraction of spans are leaves (no children) and how much of the
# covered time is instrumented, then lists spans sorted by uncovered ("gap")
# time -- regions inside a span that has children but where no child runs --
# and renders gap strips per span.
#
# Requires tracy-csvexport (the only way to decode the binary .tracy format).
# Located via --csvexport flag, $env.TRACY_CSVEXPORT, PATH, or common build dirs.

def find-csvexport [explicit: string] {
  let cands = ([
    $explicit
    (try { $env.TRACY_CSVEXPORT } catch { "" })
    "tracy-csvexport"
    "~/tracy/csvexport/build/tracy-csvexport"
    "/tmp/csvexport-build/tracy-csvexport"
  ] | where {|c| not ($c | is-empty) })
  for c in $cands {
    let p = (try { $c | path expand } catch { $c })
    if ($p | path exists) { return $p }
    let w = (try { which $c | get 0.path } catch { "" })
    if not ($w | is-empty) { return $w }
  }
  print -e "error: tracy-csvexport not found (build wolfpld/tracy csvexport, or set --csvexport / $env.TRACY_CSVEXPORT)"
  exit 1
}

def fmt-ms [] { let ns = ($in | into int)
  let ms = ($ns / 1e6)
  if $ms >= 1 { $"($ms | math round -p 1)ms" } else if $ns >= 1000 { $"(($ns / 1e3) | math round -p 1)µs" } else { $"($ns)ns" }
}

def fmt-ms-n [] { let ns = ($in | into int)
  let ms = ($ns / 1e6)
  if $ms >= 1 { ($ms | math round -p 1 | into string) } else { ($ms | math round -p 2 | into string) }
}

def bar [frac: float, width: int, color: string] {
  let blocks = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"]
  let full = ($frac * $width)
  let eighths = ($full * 8 | math round | into int)
  let n = ($eighths // 8)
  let idx = ($eighths mod 8)
  let b = ($blocks | get $idx)
  if $n <= 0 {
    if $idx <= 0 { "" } else { $"($color)($b)(ansi reset)" }
  } else {
    let body = ("" | fill -w $n -c "█")
    $"($color)($body)($b)(ansi reset)"
  }
}

def main [
  trace: path,              # .tracy capture
  span?: string,            # optional: scope to subtree of spans whose name contains this
  --top: int = 5,           # how many gap strips to render
  --width: int = 100,        # strip width in chars
  --csvexport: string = "", # path to tracy-csvexport
  --min-gap: float = 0.0,   # hide strip gap labels below this ms
  --redundant,            # instead of gaps: list child spans that fill (almost) all of their parent
  --min-calls: int = 20,    # redundant mode: ignore parent/child pairs with fewer calls
  --redundant-top: int = 40, # redundant mode: rows to print
] {
  let cx = (find-csvexport $csvexport)
  print -e $"(ansi attr_dimmed)[1/3] exporting zones with tracy-csvexport…(ansi reset)"
  let rows = (try {
      ^$cx -u -s (char tab) $trace
      | lines
      | skip 1
      | each {|l|
          let p = ($l | split row "\t")
          if ($p | length) >= 6 {
            try {
              {name: ($p | get 0), start: ($p | get 3 | into int), dur: ($p | get 4 | into int), thread: ($p | get 5 | into int)}
            } catch { null }
          } else { null }
        }
      | where {|r| $r != null }
      | insert end {|r| $r.start + $r.dur }
      | insert sort_end {|r| 0 - $r.end }
      | sort-by thread start sort_end
      | reject sort_end
    } catch {|e|
      print -e $"error: tracy-csvexport failed: ($e)"
      exit 1
    })
  if ($rows | is-empty) {
    print -e "error: no zones in trace"
    exit 1
  }

  # ── tree walk: one streaming pass with a small stack state ──────────────
  # events: c = zone close {i,p,n,s,d,g,k,r}  (g=self, k=children, r=root)
  #         s = gap site   {p,n,v,x,g}        (parent, prev-child, next-child)
  let flt = ($span | default "")
  let total_rows = ($rows | length)
  print -e $"(ansi attr_dimmed)[2/3] walking ($total_rows) zones…(ansi reset)"
  let sentinel = {name: "", start: 9223372036854775807, dur: 0, end: 9223372036854775807, thread: -1}
  let events = ((($rows | each {|r| $r }) | append $sentinel)
    | generate {|z, s|
        mut st = $s
        mut evs = []
        mut newthread = false
        if $st.thread != null and $z.thread != $st.thread { $newthread = true }
        while not ($st.stack | is-empty) {
          let f = ($st.stack | last)
          if not $newthread and $z.start < $f.end { break }
          $st.stack = ($st.stack | drop 1)
          let self_t = (($f.end - $f.start) - $f.child_sum)
          if $f.emit {
            if $f.k > 0 and ($f.end - $f.cursor) > 0 {
              $evs = ($evs | append {t: "s", p: $f.i, n: $f.name, v: $f.last, x: "∅", g: ($f.end - $f.cursor)})
            }
            $evs = ($evs | append {t: "c", i: $f.i, p: $f.parent, n: $f.name, s: $f.start, d: ($f.end - $f.start), g: $self_t, k: $f.k, r: $f.root})
          }
          if $f.root { $st.scope = false }
        }
        if $newthread or $st.thread == null { $st.thread = $z.thread }
        if $z.thread == -1 { return {out: $evs, next: $st} }
        mut emit = true
        mut root = false
        if not ($flt | is-empty) {
          if $st.scope {
            $emit = true
          } else if ($z.name | str contains $flt) {
            $st.scope = true
            $emit = true
            $root = true
          } else {
            $emit = false
          }
        } else {
          $root = ($st.stack | is-empty)
        }
        if not ($st.stack | is-empty) {
          let p = ($st.stack | last)
          let gap = ($z.start - $p.cursor)
          if $gap > 0 and $p.emit {
            $evs = ($evs | append {t: "s", p: $p.i, n: $p.name, v: $p.last, x: $z.name, g: $gap})
          }
          $st.stack = ($st.stack | drop 1)
          let p2 = ($p | upsert cursor $z.end | upsert last $z.name | upsert k ($p.k + 1) | upsert child_sum ($p.child_sum + $z.dur))
          $st.stack = ($st.stack | append $p2)
        }
        let par_i = (if ($st.stack | is-empty) { -1 } else { ($st.stack | last).i })
        $st.stack = ($st.stack | append {
          i: $st.idx, parent: $par_i,
          name: $z.name, start: $z.start, end: $z.end, cursor: $z.start,
          k: 0, child_sum: 0, last: "∅", emit: $emit, root: $root
        })
        $st.idx = $st.idx + 1
        if ($st.idx mod 25000) == 0 {
          print -e -n $"\r(ansi attr_dimmed)  ($st.idx * 100 / $total_rows | math floor)%  \(($st.idx)/($total_rows)\)(ansi reset)  "
        }
        {out: $evs, next: $st}
      }
      {stack: [], thread: null, scope: false, idx: 0}
    | flatten)

  print -e $"\r(ansi attr_dimmed)[3/3] analyzing gaps…                              (ansi reset)"
  let closes = ($events | where t == "c")
  let sites = ($events | where t == "s")
  if ($closes | is-empty) {
    print -e $"error: no spans matching \"($flt)\" in trace"
    if not ($flt | is-empty) {
      print -e "available spans (by count):"
      let names = ($rows | group-by name | items {|n, g| {n: $n, c: ($g | length)} } | sort-by c | reverse | first 20)
      for s in $names { print -e $"  ($s.c | into string | fill -w 8 -a r)  ($s.n)" }
    }
    print -e "error: no zones matched scope"
    exit 1
  }

  # ── summary ────────────────────────────────────────────────────────────
  let all_n = ($closes | length)
  let leaf_n = ($closes | where k == 0 | length)
  let leaf_t = ($closes | where k == 0 | get d | math sum)
  let gap_t = ($closes | where k > 0 | get g | math sum)
  let covered = ($leaf_t + $gap_t)
  let root_ms = (if ($flt | is-empty) {
      (($rows.end | math max) - ($rows.start | math min))
    } else {
      (try { $closes | where r | get d | math sum } catch { 0 })
    })
  let stem = ($"(ansi attr_dimmed)(($trace | path parse).stem)(ansi reset)")
  let scope_txt = (if ($flt | is-empty) {
      $"(ansi cyan)global(ansi reset) · ($all_n) spans"
    } else {
      let rn = ($closes | where r | length)
      $"(ansi cyan)\"($flt)\"(ansi reset) subtree · ($rn) roots · ($all_n) spans"
    })
  print $"($stem) · ($scope_txt)"
  print $"leaf coverage: (ansi green_bold)(($leaf_n * 100 / $all_n) | math round -p 1)%(ansi reset) of spans · (ansi green_bold)(($leaf_t * 100 / $covered) | math round -p 1)%(ansi reset) of time \(($leaf_t | fmt-ms) / ($covered | fmt-ms)\) · gaps (ansi red_bold)($gap_t | fmt-ms)(ansi reset)"
  print ""

  # ── REDUNDANCY ─────────────────────────────────────────────────────────
  if $redundant {
    let parents = ($closes | select i d n | rename pi pd pn)
    let pairs = ($closes
      | where p >= 0
      | select p n d
      | join $parents p pi
      | group-by --to-table pn n
      | each {|g| {
          parent: $g.pn
          child: $g.n
          calls: ($g.items | length)
          child_ms: ($g.items | get d | math sum)
          parent_ms: ($g.items | get pd | math sum)
        } }
      | where calls >= $min_calls
      | insert share {|r| ($r.child_ms | into float) / ($r.parent_ms | into float) }
      | sort-by share --reverse)
    print $"(ansi white_bold)REDUNDANT SPANS \(child time as share of its parent, highest first\)(ansi reset)"
    let pw = ([($pairs | get parent | each {|n| $n | str length } | math max) 32] | math min)
    let cw = ([($pairs | get child | each {|n| $n | str length } | math max) 32] | math min)
    print $"(ansi attr_dimmed)(('parent' | fill -w $pw)) (('child' | fill -w $cw)) (('calls' | fill -w 7 -a r)) (('child_ms' | fill -w 9 -a r)) (('share' | fill -w 7 -a r))(ansi reset)"
    for r in ($pairs | first $redundant_top) {
      let pn = (if ($r.parent | str length) > $pw { $"(($r.parent | str substring 0..<($pw - 1)))…" } else { $r.parent })
      let cn = (if ($r.child | str length) > $cw { $"(($r.child | str substring 0..<($cw - 1)))…" } else { $r.child })
      let pct = ($r.share * 100 | math round -p 1)
      let col = (if $r.share >= 0.95 { (ansi red_bold) } else if $r.share >= 0.8 { (ansi yellow) } else { (ansi green) })
      print $"($pn | fill -w $pw) ($cn | fill -w $cw) ($r.calls | into string | fill -w 7 -a r) ($r.child_ms | fmt-ms-n | fill -w 9 -a r) ($col)(($pct | into string) | fill -w 6 -a r)%(ansi reset)"
    }
    return
  }

  # ── BY SPAN ────────────────────────────────────────────────────────────
  let site_cnt = ($sites | group-by n)
  let byspan = ($closes
    | group-by n
    | items {|name, grp| {
        name: $name
        spans: ($grp | length)
        span_ms: ($grp | get d | math sum)
        gaps: (try { $site_cnt | get $name | length } catch { 0 })
        gap_ns: (try { $grp | where k > 0 | get g | math sum } catch { 0 })
      } }
    | where gap_ns > 0
    | sort-by gap_ns)
  if ($byspan | is-empty) {
    print "no gaps found -- everything inside a span is covered by children"
    return
  }
  print $"(ansi white_bold)BY SPAN \(sorted by uncovered time\)(ansi reset)"
  let nw = ([($byspan | get name | each {|n| $n | str length } | math max) 44] | math min)
  let max_gap = ($byspan | get gap_ns | math max | into float)
  print $"(ansi attr_dimmed)(('span' | fill -w $nw)) (('spans' | fill -w 7 -a r)) (('span_ms' | fill -w 9 -a r)) (('gaps' | fill -w 7 -a r)) (('gap' | fill -w 9 -a r))(ansi reset)"
  for r in ($byspan | reverse) {
    let b = (bar (($r.gap_ns | into float) / $max_gap) 24 (ansi red_bold))
    let nm = (if ($r.name | str length) > $nw { $"(($r.name | str substring 0..<($nw - 1)))…" } else { $r.name })
    print $"(ansi white_bold)($nm | fill -w $nw)(ansi reset) ($r.spans | into string | fill -w 7 -a r) ($r.span_ms | fmt-ms-n | fill -w 9 -a r) ($r.gaps | into string | fill -w 7 -a r) (ansi red_bold)(($r.gap_ns | fmt-ms) | fill -w 9 -a r)(ansi reset) ($b)"
  }
  print ""

  # ── GAP STRIPS ─────────────────────────────────────────────────────────
  let shown = ($byspan | reverse | first ([$top ($byspan | length)] | math min))
  for r in $shown {
    let name = $r.name
    let cands = ($closes | where n == $name and k > 0 | sort-by g)
    if ($cands | is-empty) { continue }
    # the instance with the most uncovered time, so rare large holes show up
    let rep = ($cands | last)
    let kids = ($closes | where p == $rep.i | sort-by s)
    if ($kids | is-empty) { continue }
    let my_sites = ($sites | where p == $rep.i)
    let site_avg = ($my_sites
      | insert key {|s| $"($s.v)→($s.x)" }
      | group-by key
      | items {|k, g| {key: $k, avg: ((($g | get g | math sum) | into float) / ($g | length))} })
    # segments: gap, kid, gap, kid, ..., gap (gap label = avg per site)
    mut segs = []
    mut prev = "∅"
    mut si = 0
    let nk = ($kids | length)
    for k in ($kids | append {n: "∅", d: 0}) {
      let sk = $"($prev)→($k.n)"
      let avg = (try { $site_avg | where key == $sk | get 0.avg } catch { 0.0 })
      let lbl = (if $avg >= (($min_gap | into float) * 1e6) and $avg > 0 { ($avg | into int | fmt-ms) } else { "" })
      $segs = ($segs | append {gap: true, label: $lbl, w: ([$avg 1] | math max)})
      if $si < $nk {
        $segs = ($segs | append {gap: false, label: $k.n, w: ([$k.d 1] | math max)})
      }
      $prev = $k.n
      $si = $si + 1
    }
    # merge runs of consecutive same-name children (fold gaps inside a run)
    mut merged = []
    mut i = 0
    let ns = ($segs | length)
    while $i < $ns {
      let s = ($segs | get $i)
      if $s.gap or ($i + 1) >= $ns {
        $merged = ($merged | append $s)
        $i = $i + 1
      } else {
        mut w = $s.w
        mut c = 1
        let cname = $s.label
        mut j = $i + 1
        while ($j + 1) < $ns and (($segs | get $j).gap) and (($segs | get ($j + 1)).label == $cname) and not (($segs | get ($j + 1)).gap) {
          $w = $w + (($segs | get $j).w) + (($segs | get ($j + 1)).w)
          $c = $c + 1
          $j = $j + 2
        }
        $merged = ($merged | append {gap: false, label: (if $c > 1 { $"($cname) ×($c)" } else { $cname }), w: $w})
        $i = $j
      }
    }
    # cap strip width: elide the middle if still too many segments
    let maxseg = 12
    if ($merged | length) > $maxseg {
      let keep = ($maxseg - 5)
      let head = ($merged | first $keep)
      let tail = ($merged | last 4)
      let dropped = ($merged | skip $keep | drop 4 | get w | math sum)
      $merged = ($head | append {gap: true, label: "⋯", w: $dropped} | append $tail)
    }
    # width allocation: proportional to duration, with per-segment minimums
    let minw = ($merged | each {|s| if $s.gap { ([(($s.label | str length) + 2) 10] | math min) } else { ([(($s.label | str length) + 2) 12] | math min) } })
    let total_w = ($merged | get w | math sum | into float)
    mut widths = []
    mut used = 0
    mut j2 = 0
    for s in $merged {
      let wmin = ($minw | get $j2)
      let wraw = ([((($s.w | into float) / $total_w * $width) | math round | into int) $wmin] | math max)
      $widths = ($widths | append $wraw)
      $used = $used + $wraw
      $j2 = $j2 + 1
    }
    if $used > $width {
      let u = $used
      mut widths2 = []
      mut q = 0
      for s in $merged {
        let wmin = ($minw | get $q)
        let scaled = (((($widths | get $q) * $width / $u) | math round | into int))
        $widths2 = ($widths2 | append ([$scaled $wmin] | math max))
        $q = $q + 1
      }
      $widths = $widths2
    }
    print $"(ansi white_bold)GAPS · ($name)(ansi reset) (ansi attr_dimmed)(($r.gap_ns | fmt-ms)) total · worst instance ($rep.g | fmt-ms) uncovered of ($rep.d | fmt-ms)(ansi reset)"
    mut line = "  "
    mut j3 = 0
    for s in $merged {
      let w = ($widths | get $j3)
      if $s.gap {
        let lbl = $s.label
        let pad = ($w - ($lbl | str length))
        if $pad < 0 {
          let body = ("" | fill -w $w -c "░")
          $line = $"($line)(ansi dark_gray)($body)(ansi reset)"
        } else {
          let l = (($pad / 2) | math floor)
          let rr = ($pad - $l)
          let lb = ("" | fill -w $l -c "░")
          let rb = ("" | fill -w $rr -c "░")
          $line = $"($line)(ansi dark_gray)($lb)(ansi red_bold)($lbl)(ansi reset)(ansi dark_gray)($rb)(ansi reset)"
        }
      } else {
        let inner = ($w - 2)
        let lbl = $s.label
        let t = (if ($lbl | str length) > $inner {
            let t2 = (if (" ×" in $lbl) { let cnt = ($lbl | split row " ×" | last); let suf = $"…×($cnt)"; let nm = ($lbl | split row " ×" | first); let pn = ([($inner - ($suf | str length)) 1] | math max); $"($nm | str substring 0..($pn - 1))($suf)" } else { $lbl })
            if ($t2 | str length) > $inner { $t2 | str substring 0..($inner - 1) } else { $t2 | fill -w $inner -c " " -a c }
          } else {
            $lbl | fill -w $inner -c " " -a c
          })
        $line = $"($line)(ansi cyan_bold)├($t)┤(ansi reset)"
      }
      $j3 = $j3 + 1
    }
    print $line
    print ""
  }
}

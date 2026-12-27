.pragma library

var shownTooltip = null

function claimTooltip(tooltip) {
    if (shownTooltip && shownTooltip !== tooltip) shownTooltip.hide()
    shownTooltip = tooltip
}

function releaseTooltip(tooltip) {
    if (shownTooltip === tooltip) shownTooltip = null
}

function hasAction(buttons, action) {
    if (!buttons) return false
    for (var i = 0; i < buttons.length; i++) {
        if (buttons[i].action === action) return true
    }
    return false
}

function hasFailedUnits(summary) {
    return !!(summary && summary.failed_units && summary.failed_units.length > 0)
}

function badge(status) {
    if (!status) return { tone: "accent", icon: "box" }

    var phase = status.phase
    var buttons = status.view ? status.view.buttons : []

    if (phase === "setup") {
        if (status.setup === null && hasAction(buttons, "check")) {
            return { tone: "warning", icon: "warning" }
        }
        if (status.setup === null || (status.setup && status.setup.busy === true)) {
            return { tone: "busy", icon: "ring" }
        }
        return { tone: "accent", icon: "folder" }
    }

    if (phase === "cleaning" || phase === "preparing" || phase === "building"
        || phase === "activating" || phase === "rolling_back") {
        return { tone: "busy", icon: "ring" }
    }

    if (status.checking === true && (phase === "idle" || phase === "available" || phase === "blocked")) {
        return { tone: "busy", icon: "ring" }
    }

    if (phase === "ready") {
        return { tone: "accent", icon: "box" }
    }

    if (phase === "available") {
        return { tone: "accent", icon: "download" }
    }

    if (phase === "blocked") {
        return { tone: "warning", icon: "warning" }
    }

    if (phase === "failed") {
        if (status.view && status.view.title === "Password needed") {
            return { tone: "accent", icon: "lock" }
        }
        return { tone: "error", icon: "cross" }
    }

    if (phase === "done") {
        if (hasAction(buttons, "restart")) {
            return { tone: "warning", icon: "restart" }
        }
        var title = status.view ? status.view.title : ""
        if (hasFailedUnits(status.summary) && title !== "Previous system restored") {
            return { tone: "warning", icon: "warning" }
        }
        return { tone: "success", icon: "check" }
    }

    if (phase === "idle") {
        if (status.last_check_error) {
            return { tone: "warning", icon: "warning" }
        }
        if (status.relation === "up_to_date") {
            return { tone: "success", icon: "check" }
        }
        if (status.relation === "behind" || status.relation === "unknown_revision" || status.relation === "unknown_commit") {
            return { tone: "accent", icon: "download" }
        }
        if (status.relation === "diverged" || status.relation === "unchecked") {
            return { tone: "accent", icon: "box" }
        }
    }

    return { tone: "accent", icon: "box" }
}

// History entries: failed is error/cross, any failed service is warning/warning,
// next_boot is accent/restart, everything else is success/check.
function historyBadge(entry) {
    if (!entry) return { tone: "accent", icon: "box" }
    if (entry.result === "failed") {
        return { tone: "error", icon: "cross" }
    }
    if (hasFailedUnits(entry.summary)) {
        return { tone: "warning", icon: "warning" }
    }
    if (entry.result === "next_boot") {
        return { tone: "accent", icon: "restart" }
    }
    return { tone: "success", icon: "check" }
}

function isLater(action) {
    return action === "later-1h" || action === "later-4h" || action === "later-tomorrow"
}

// "Show summary" is not a daemon button; it is appended by the caller, not by
// this function.
function groups(buttons, phase) {
    var primary = null
    var rest = []
    var list = buttons || []
    for (var i = 0; i < list.length; i++) {
        var button = list[i]
        if (primary === null && button.style === "primary") {
            primary = button
        } else {
            rest.push(button)
        }
    }

    var main = []
    var later = []
    var local = []
    var footer = []
    var footerRollBack = phase !== "failed" && phase !== "done"

    for (var j = 0; j < rest.length; j++) {
        var item = rest[j]
        if (isLater(item.action)) {
            later.push(item)
        } else if (item.action === "setup") {
            footer.push(item)
        } else if (item.action === "roll-back" && footerRollBack) {
            footer.push(item)
        } else if (item.action === "test" || item.action === "switch") {
            local.push(item)
        } else {
            main.push(item)
        }
    }

    return { primary: primary, main: main, later: later, local: local, footer: footer }
}

// Warning lines are details that start with "On battery" or "Warning: ", or
// equal "Metered connection.".
function splitDetails(details) {
    var warnings = []
    var rest = []
    var list = details || []
    for (var i = 0; i < list.length; i++) {
        var line = list[i]
        if (line.indexOf("On battery") === 0 || line.indexOf("Warning: ") === 0 || line === "Metered connection.") {
            warnings.push(line)
        } else {
            rest.push(line)
        }
    }
    return { warnings: warnings, rest: rest }
}

function formatSize(bytes) {
    var units = ["B", "KiB", "MiB", "GiB", "TiB"]
    var value = bytes
    var unit = 0
    while (value >= 1024 && unit < units.length - 1) {
        value /= 1024
        unit += 1
    }
    return (unit === 0 ? value.toFixed(0) : value.toFixed(1)) + " " + units[unit]
}

function sizeLine(summary) {
    if (!summary || !summary.closure) return "Package sizes are unknown."
    return formatSize(summary.closure.old_size) + " -> " + formatSize(summary.closure.new_size)
}

function packageLine(change) {
    if (change.kind === "added") return change.name + " added (" + change.new.join(", ") + ")"
    if (change.kind === "removed") return change.name + " removed (" + change.old.join(", ") + ")"
    return change.name + " " + change.old.join(", ") + " -> " + change.new.join(", ")
}

function commitLine(commit) {
    var short = commit.id.substring(0, Math.min(7, commit.id.length))
    return short + " " + commit.subject
}

function cleanupLine(result) {
    var word = result.removed === 1 ? "generation" : "generations"
    if (result.freed) return "Removed " + result.removed + " " + word + ", freed " + result.freed + "."
    return "Removed " + result.removed + " " + word + "."
}

function packageCounts(summary) {
    var counts = { changed: 0, added: 0, removed: 0 }
    var packages = (summary && summary.closure) ? summary.closure.packages : []
    for (var i = 0; i < packages.length; i++) {
        var kind = packages[i].kind
        if (kind === "changed") counts.changed += 1
        else if (kind === "added") counts.added += 1
        else if (kind === "removed") counts.removed += 1
    }
    return counts
}

function countsText(counts) {
    var parts = []
    if (counts.changed > 0) parts.push(counts.changed + " changed")
    if (counts.added > 0) parts.push(counts.added + " added")
    if (counts.removed > 0) parts.push(counts.removed + " removed")
    if (parts.length === 0) return "No package changes"
    return parts.join(", ")
}

function sizeChangeText(summary) {
    if (!summary || !summary.closure) return "No size change"
    var diff = summary.closure.new_size - summary.closure.old_size
    if (diff === 0) return "No size change"
    var sign = diff > 0 ? "+" : "-"
    return sign + formatSize(Math.abs(diff))
}

// Summary head: counts on the left, size change on the right, total sizes below.
// Without a closure the counts and the size change are unknown, not zero.
function summaryHead(summary) {
    if (!summary || !summary.closure) {
        return { counts: "", size: "", total: sizeLine(summary) }
    }
    return {
        counts: countsText(packageCounts(summary)),
        size: sizeChangeText(summary),
        total: sizeLine(summary)
    }
}

// Summary rows: a header, then the packages, commits, failed services and the
// clean-up result, each only when that part has data.
function summaryRows(summary) {
    var rows = []
    if (!summary) return rows

    var packages = summary.closure ? summary.closure.packages : []
    if (packages.length > 0) {
        rows.push({ type: "header", left: "Packages", right: "", change: null, full: "Packages" })
        for (var i = 0; i < packages.length; i++) {
            var change = packages[i]
            var right
            if (change.kind === "added") right = "added " + change.new.join(", ")
            else if (change.kind === "removed") right = "removed " + change.old.join(", ")
            else right = change.old.join(", ") + " -> " + change.new.join(", ")
            rows.push({
                type: "package",
                left: change.name,
                right: right,
                change: change.kind,
                full: packageLine(change)
            })
        }
    }

    var commits = summary.commits || []
    if (commits.length > 0) {
        rows.push({ type: "header", left: "Commits", right: "", change: null, full: "Commits" })
        for (var j = 0; j < commits.length; j++) {
            var commit = commits[j]
            var short = commit.id.substring(0, Math.min(7, commit.id.length))
            rows.push({
                type: "commit",
                left: short,
                right: commit.subject,
                change: null,
                full: commitLine(commit)
            })
        }
    }

    var failedUnits = summary.failed_units || []
    if (failedUnits.length > 0) {
        rows.push({ type: "header", left: "Failed services", right: "", change: null, full: "Failed services" })
        for (var k = 0; k < failedUnits.length; k++) {
            var unit = failedUnits[k]
            rows.push({ type: "unit", left: unit, right: "", change: null, full: unit })
        }
    }

    if (summary.cleanup) {
        var line = cleanupLine(summary.cleanup)
        rows.push({ type: "cleanup", left: line, right: "", change: null, full: line })
    }

    return rows
}

var historyTitles = {
    update: {
        installed: "Update installed",
        next_boot: "Update installed for the next start",
        failed: "Update failed"
    },
    switch: {
        installed: "Changes installed",
        next_boot: "Changes installed for the next start",
        failed: "Switch failed"
    },
    roll_back: {
        installed: "Previous system restored",
        next_boot: "Previous system restored for the next start",
        failed: "Roll back failed"
    }
}

function historyTitle(entry) {
    if (!entry) return ""
    var byKind = historyTitles[entry.kind]
    if (!byKind) return ""
    return byKind[entry.result] || ""
}

function shortRevision(revision) {
    return (revision && revision.length > 0) ? revision.substring(0, 7) : "unknown"
}

function revisions(summary) {
    var oldRevision = summary ? summary.old_revision : null
    var newRevision = summary ? summary.new_revision : null
    return shortRevision(oldRevision) + " -> " + shortRevision(newRevision)
}

function choiceLine(choice) {
    var parts = []
    if (choice.created) parts.push(formatHistoryDate(choice.created))
    if (choice.revision) parts.push(shortRevision(choice.revision))
    return parts.join(" \u00b7 ")
}

function formatHistoryDate(time) {
    var date = new Date(time * 1000)
    var months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
    var hours = ("0" + date.getHours()).slice(-2)
    var minutes = ("0" + date.getMinutes()).slice(-2)
    return date.getDate() + " " + months[date.getMonth()] + " " + hours + ":" + minutes
}

function historyLine(entry) {
    if (!entry) return ""
    return formatHistoryDate(entry.time) + " \u00b7 " + revisions(entry.summary)
}

// error, commits, size and packages (only with a closure), "<unit> failed".
function historyDetails(entry) {
    var lines = []
    if (!entry) return lines
    if (entry.error) lines.push(entry.error)

    var summary = entry.summary
    if (summary) {
        var commits = summary.commits || []
        for (var i = 0; i < commits.length; i++) {
            lines.push(commitLine(commits[i]))
        }
        if (summary.closure) {
            lines.push(sizeLine(summary))
            var packages = summary.closure.packages || []
            for (var j = 0; j < packages.length; j++) {
                lines.push(packageLine(packages[j]))
            }
        }
        var failedUnits = summary.failed_units || []
        for (var k = 0; k < failedUnits.length; k++) {
            lines.push(failedUnits[k] + " failed")
        }
    }
    return lines
}

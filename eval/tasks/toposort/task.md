# toposort
Standard input lines (ignore blank lines) are `A: B C D` meaning task A depends on tasks B, C and D (they must come before A). The dependency list may be empty (`A:`). Every name mentioned anywhere is a task, even if it never has its own line; a task may have several lines, whose dependencies combine.
Print a build order, one task per line: repeatedly pick, among tasks whose dependencies are all already printed, the alphabetically smallest one.
If at some point tasks remain but none is ready, print `cycle: ` followed by the remaining tasks in alphabetical order separated by single spaces, and stop (after the tasks already printed).

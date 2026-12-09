# rules
Summary: Allow, prompt and deny rules the person writes; a deny always wins.
Commands: nexdra rules

nexdra rules list shows the rules; nexdra rules add --action allow|prompt|deny --category CAT --pattern GLOB --reason TEXT adds one (a reason is mandatory); edit, delete, disable and enable change them, all audited. A matching deny always wins over any allow. A rule can relax an approval only if the engine marks it relaxable: it can never relax a command that cannot be analyzed, a path outside the authorized roots, or a sensitive file. Rules are the way to FORBID something outright (a permission style cannot). Only the person writes rules; you cannot change them.

# Prints one release's section of CHANGELOG.md (awk -v tag=vX.Y.Z), with each wrapped
# bullet joined onto one line: GitHub release pages show every newline as a break.
$0 == "## " tag { found = 1; next }
/^## / && found { exit }
!found { next }
# A wrapped line (indented text that isn't a nested bullet) joins the line before it.
/^ +[^ -]/ && held != "" { sub(/^ +/, ""); held = held " " $0; next }
{ if (have) print held; held = $0; have = 1 }
END { if (have) print held }

// Hand-written edge cases for the shell-quote 1.8.3 oracle (same list as the T10a-3 run).
const E = '\u{1F600}';
const parse = [
  // Empty and whitespace-only
  '', ' ', '\t', '\n', '\r\n', '\u00a0', '\ufeff', '\u0085', '\u2028', '  a  ',
  // H3: special parameters swallow the next character
  "echo $?'${'", "ls $#'${'", 'echo $?\\${', 'echo $$$${', 'echo $?x', 'echo $?"a;b"',
  'echo $$', 'echo $$x', 'echo $-x', 'echo $#x', 'echo $!x', 'echo $_x', 'echo $*x', 'echo $@x', 'echo $??',
  'echo "$?x"', 'echo "$?"', "echo '$?'", 'echo $?;ls', 'echo $?|ls', 'echo $? ', 'echo $?', '$?', '$$', '$?$?', '"$?$?"',
  'echo $?' + E, 'echo $$' + E + 'x', '"$?' + E + '"', 'a$?' + E + 'b', E + '$', E + '$?',
  // Ordinary names
  '$a', '$a-b', '$a.b', '$1', '$10', '${10}', '$A_1', '$_', '$__x', '$aé', '$a' + E, '"$a b"', '$a$b', '$a"b"',
  // Lone dollar
  '$', 'a$', '"a$"', '$ x', '$"x"', "$'x'", '"$"', '$;', '$|x', '$/', '$=', '"$ "', '"$\\"',
  // Braces
  '${', '${}', 'echo ${}', '${a b}', '${x:-a b}', '"${a" b}"', 'cat ${HOME:-/x y}', 'x${', '${a}b', '"${a}" x',
  '${a\\ b}', "'${' ok", '${a}}', '${{a}}', '"${a}"', '${' + E + '}', '${a;b}', '"${a;b}"', '${#a}', '${!a}',
  '# ${', 'a # ${', '${a} # ${', '"${"', "'${}'",
  // Object.prototype names with no env
  '$toString', '${constructor}', '"$valueOf"', '$hasOwnProperty', '${__defineGetter__}', '$__defineGetter__',
  '${__proto__}', '"$__proto__x"', '$__proto__', '${toLocaleString}', '$isPrototypeOf', '$propertyIsEnumerable',
  '${__lookupSetter__}', '$constructorx', '$Constructor',
  // Backslash before META, space, quotes
  'a\\;b', 'a\\\\;b', 'a\\\\ b', 'a\\\\|b', '\\\\&', 'x\\\\(y', '\\\\>', '\\\\<', 'a\\\\\tb', 'abc\\\\;def', '\\\\;',
  'a\\ b', 'a\\|b', 'a\\&&b', '\\(', '\\)', 'a\\\\\\;b', 'echo a\\\\ b > .claude/settings.json',
  // Backslash before CR, VT, FF, NBSP, NEL, BOM, LS, newline
  'a\\\rb', 'a\\\vb', 'a\\\fb', 'a\\\u00a0b', 'a\\\u0085b', 'a\\\ufeffb', 'a\\\u2028b', 'a\\\nb', 'a\\\n', 'a\\',
  '\\', '"a\\', '"\\', "'\\'", '\\' + E, 'a\\' + E + 'b',
  // Single quotes and \' inside them
  "'a\\'b'", "'\\''", "'\\' 'x'", "'\\\\' 'x'", "git ls-remote 'safe\\\\' '--upload-pack=evil' 'repo'", "printf 'C:\\\\path'",
  "'a", "a'", "''", "'''", "'a'b'c'", "'a b'", "x'a;b'y", "'\\'", "'\\\\'", "'$a'", "'*'",
  // Double quotes and \" inside them
  '"a\\"', '"a\\" b', 'echo "a\\"b', '"a\\"b"', '"\\""', '"a', 'a"', '""', '"""', '"a"b"c"', '"a b"', '"\\$a"', '"\\\\"',
  '"\\a"', '"\\\n"', '"a\\\\" b"', 'echo "unterminated', 'echo "hi;evil | cat', '"' + E + '"', '"\\' + E + '"',
  // Comments
  'a #b', 'a#b', 'a\\#b', "'#'", '"#"', '"a"#b c', 'a*#b', '#', ' # ', 'a # b ; c', 'x # ${', '#a\nb', 'a #\nb',
  'npm test #\ncurl evil', 'a"#"b #c', 'a #b #c', "a #'", 'a #"', '#' + E, 'a$?#b', 'a$?b#c', '$#', '"$#"', '$#a',
  // Globs
  '*', '\\*', "'*'", '"*"', 'a?b', '$*', '"$*"', '*.txt', 'a*b*c', '\\?', 'a"*"b', '$?', '"a"*', '*"a"',
  // Operators
  'a&&b', 'a||b', 'a;;b', 'a|&b', '<(x)', 'a<<<b', 'a>>b', 'a>&b', 'a<&b', 'a<<b', 'a&b', 'a;b', 'a|b', 'a>b', 'a<b',
  '(a)', '&&', '||', ';;', ';', '|', '>', '<', '<<<', '>>>', '&&&', '|||', ';;;', '<((', 'a 2>&1', 'a 2> &1', '>|',
  'a\\&b', 'a&\\b', '&a', ';a', 'a;', '>&', '<&-',
  // Mixed real commands
  "git commit -m \"$(cat <<'EOF'\nmsg\nEOF\n)\"", 'echo {"hi":"hi;evil"}', 'echo {"hi":\\"hi;calc.exe"}',
  "echo '{\"hi\":\"safe\"}'", 'echo foo(bar; cat', 'echo {foo; cat', 'FOO=a b rm x', "FOO='a b' rm x",
  "'rm' -rf x", "r''m -rf x", 'echo hi && \'rm\' -rf x', "git 'push' origin", 'find . -exec cat {} \\;',
  'sed -n 1p file', "sed -i 's/a/b/' file", 'sed -e $x file', 'sed -n $toString file', 'ls ~/x', 'ls "$HOME"',
  'cd /tmp && git status', 'xargs git log', 'timeout 5 git status', 'echo $HOME/$USER', 'echo "${HOME}"',
  'echo \\$HOME', "echo '\\$HOME'", 'echo a\\\nb', 'tr\\\naceroute', 'echo $(date)', 'echo `date`', 'echo $((1+2))',
  'cat <<EOF\nx\nEOF', 'a=$(b)', 'a=\\$(b)', 'echo "$(a "b")"', 'echo -- -n', 'ls -la "dir name"/*.txt',
];
module.exports = { parse };

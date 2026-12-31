git init -q -b main . && printf 'foo\nbar foo\nfoo bar\n' >a && printf 'bar\nx1\n\nMixed Case\nlast' >b && mkdir d && printf 'foo.bar(1);\n\tfoo\n' >d/c && git add . && git commit -qm one

git grep foo

git grep 'foo$'

git grep 'bar$' -- a b

git grep '^bar'

git grep -n 'o\b'

git grep -c 'foo'

git grep -l 'r$'

git grep -L 'r$'

git grep -i 'mixed case$'

git grep -v foo -- a

git grep -e foo --and -e bar

git grep -E 'x[0-9]+$'

git grep -F 'foo.bar('

git grep -w -o foo d

git grep 'last$' HEAD

git grep -q nothing

cat >r.rs <<'X'
pub struct Shape {
    a: u32,
}
impl Shape {
    pub(crate) async fn area(&self) -> u32 {
        let one = 1;
        let two = 2;
        let three = 3;
        let four = 4;
        one + two + three + four
    }
}
X
cat >c.cpp <<'X'
class Shape {
public:
	int area() const
	{
		int one = 1;
		int two = 2;
		int three = 3;
		int four = 4;
		return one + two + three + four;
	}
};
X
printf '*.rs diff=rust\n*.cpp diff=cpp\n' >.gitattributes && git add . && git commit -qm two

sed -i 's/three = 3/three = 30/' r.rs c.cpp

git diff

git diff -W r.rs

git grep -p 'four ='

git diff --word-diff


git config diff.wordRegex '[a-z]+' && git diff --word-diff=porcelain c.cpp

git config diff.cpp.wordRegex '.' && git diff --color-words c.cpp

# Missing operands (#3158): a command reports each operand it cannot use and
# goes on with the rest, as GNU coreutils do. Expected output recorded from
# GNU bash 5.2 with GNU coreutils 9.4.

### operand_cat_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cat nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_cat_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cat a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_tac_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
tac nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_tac_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
tac a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_rev_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
rev nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_rev_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
rev a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_nl_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
nl nope a.txt; echo "rc=$?"
### expect
     1	a
rc=1
### end

### operand_nl_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
nl a.txt nope b.txt; echo "rc=$?"
### expect
     1	a
     2	b
rc=1
### end

### operand_wc_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
wc nope a.txt; echo "rc=$?"
### expect
1 1 2 a.txt
1 1 2 total
rc=1
### end

### operand_wc_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
wc a.txt nope b.txt; echo "rc=$?"
### expect
1 1 2 a.txt
1 1 2 b.txt
2 2 4 total
rc=1
### end

### operand_head_1_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
head -1 nope a.txt; echo "rc=$?"
### expect
==> a.txt <==
a
rc=1
### end

### operand_head_1_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
head -1 a.txt nope b.txt; echo "rc=$?"
### expect
==> a.txt <==
a

==> b.txt <==
b
rc=1
### end

### operand_cut_c1_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cut -c1 nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_cut_c1_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cut -c1 a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_od_c_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
od -c nope a.txt; echo "rc=$?"
### expect
0000000   a  \n
0000002
rc=1
### end

### operand_od_c_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
od -c a.txt nope b.txt; echo "rc=$?"
### expect
0000000   a  \n   b  \n
0000004
rc=1
### end

### operand_expand_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
expand nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_expand_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
expand a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_unexpand_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
unexpand nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_unexpand_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
unexpand a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_fold_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
fold nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_fold_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
fold a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_md5sum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
md5sum nope a.txt; echo "rc=$?"
### expect
60b725f10c9c85c70d97880dfe8191b3  a.txt
rc=1
### end

### operand_md5sum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
md5sum a.txt nope b.txt; echo "rc=$?"
### expect
60b725f10c9c85c70d97880dfe8191b3  a.txt
3b5d5c3712955042212316173ccf37be  b.txt
rc=1
### end

### operand_sha1sum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha1sum nope a.txt; echo "rc=$?"
### expect
3f786850e387550fdab836ed7e6dc881de23001b  a.txt
rc=1
### end

### operand_sha1sum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha1sum a.txt nope b.txt; echo "rc=$?"
### expect
3f786850e387550fdab836ed7e6dc881de23001b  a.txt
89e6c98d92887913cadf06b2adb97f26cde4849b  b.txt
rc=1
### end

### operand_sha224sum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha224sum nope a.txt; echo "rc=$?"
### expect
7c297c1793fdad2ac52a68bdd6b8fde3eb59b99c3f8c44710fde5fd7  a.txt
rc=1
### end

### operand_sha224sum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha224sum a.txt nope b.txt; echo "rc=$?"
### expect
7c297c1793fdad2ac52a68bdd6b8fde3eb59b99c3f8c44710fde5fd7  a.txt
bca0a94c276223d1b77bf1dbcec9b2c1940dffa1a6a3d6030758092f  b.txt
rc=1
### end

### operand_sha256sum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha256sum nope a.txt; echo "rc=$?"
### expect
87428fc522803d31065e7bce3cf03fe475096631e5e07bbd7a0fde60c4cf25c7  a.txt
rc=1
### end

### operand_sha256sum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha256sum a.txt nope b.txt; echo "rc=$?"
### expect
87428fc522803d31065e7bce3cf03fe475096631e5e07bbd7a0fde60c4cf25c7  a.txt
0263829989b6fd954f72baaf2fc64bc2e2f01d692d4de72986ea808f6e99813f  b.txt
rc=1
### end

### operand_sha384sum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha384sum nope a.txt; echo "rc=$?"
### expect
927b2f0395e4ce326f4ab759c75aa5fc399f7d6c3037b2deb4095279ca7ced3ca70f68f3574148680fc52d6c15bc8914  a.txt
rc=1
### end

### operand_sha384sum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha384sum a.txt nope b.txt; echo "rc=$?"
### expect
927b2f0395e4ce326f4ab759c75aa5fc399f7d6c3037b2deb4095279ca7ced3ca70f68f3574148680fc52d6c15bc8914  a.txt
13a60f1e1ba7bda37ae1f5797d6b10239ffbcf01b03a19319a5f49365913ef88d399bb49ee2e702a3276639741b14425  b.txt
rc=1
### end

### operand_sha512sum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha512sum nope a.txt; echo "rc=$?"
### expect
162b0b32f02482d5aca0a7c93dd03ceac3acd7e410a5f18f3fb990fc958ae0df6f32233b91831eaf99ca581a8c4ddf9c8ba315ac482db6d4ea01cc7884a635be  a.txt
rc=1
### end

### operand_sha512sum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sha512sum a.txt nope b.txt; echo "rc=$?"
### expect
162b0b32f02482d5aca0a7c93dd03ceac3acd7e410a5f18f3fb990fc958ae0df6f32233b91831eaf99ca581a8c4ddf9c8ba315ac482db6d4ea01cc7884a635be  a.txt
868a6ac6e1d0293d74fad07f6d95952b3e01d3d3153db677a75d8077983fd4e30db6bfc89b7608a93fb26469233a9f1a09572d687a9c5da78b203eb151040a15  b.txt
rc=1
### end

### operand_b2sum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
b2sum nope a.txt; echo "rc=$?"
### expect
bedfbb90d858c2d67b7ee8f7523be3d3b54004ef9e4f02f2ad79a1d05bfdfe49b81e3c92ebf99b504102b6bf003fa342587f5b3124c205f55204e8c4b4ce7d7c  a.txt
rc=1
### end

### operand_b2sum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
b2sum a.txt nope b.txt; echo "rc=$?"
### expect
bedfbb90d858c2d67b7ee8f7523be3d3b54004ef9e4f02f2ad79a1d05bfdfe49b81e3c92ebf99b504102b6bf003fa342587f5b3124c205f55204e8c4b4ce7d7c  a.txt
3be587a7c73db936220463c59ebe5077cb7842f3a7eceebde7cf92c0fe142bdda999a40da8365c997241095f53c7d679467861f8c159ba2141cc78fcfe09f904  b.txt
rc=1
### end

### operand_cksum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cksum nope a.txt; echo "rc=$?"
### expect
2418082923 2 a.txt
rc=1
### end

### operand_cksum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cksum a.txt nope b.txt; echo "rc=$?"
### expect
2418082923 2 a.txt
2454254050 2 b.txt
rc=1
### end

### operand_sum_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sum nope a.txt; echo "rc=$?"
### expect
32826     1 a.txt
rc=1
### end

### operand_sum_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sum a.txt nope b.txt; echo "rc=$?"
### expect
32826     1 a.txt
00059     1 b.txt
rc=1
### end

### operand_sort_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ sort nope a.txt; echo "rc=$?"
} 2>&1
### expect
sort: cannot read: nope: No such file or directory
rc=2
### end

### operand_sort_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ sort a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
sort: cannot read: nope: No such file or directory
rc=2
### end

### operand_uniq_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ uniq nope a.txt; echo "rc=$?"
} 2>&1
### expect
uniq: nope: No such file or directory
rc=1
### end

### operand_uniq_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ uniq a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
uniq: extra operand 'b.txt'
Try 'uniq --help' for more information.
rc=1
### end

### operand_paste_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ paste nope a.txt; echo "rc=$?"
} 2>&1
### expect
paste: nope: No such file or directory
rc=1
### end

### operand_paste_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ paste a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
paste: nope: No such file or directory
rc=1
### end

### operand_fmt_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
fmt nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_fmt_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
fmt a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_pr_t_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
pr -t nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_pr_t_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
pr -t a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_strings_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
strings nope a.txt; echo "rc=$?"
### expect
rc=1
### end

### operand_strings_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
strings a.txt nope b.txt; echo "rc=$?"
### expect
rc=1
### end

### operand_base64_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ base64 nope a.txt; echo "rc=$?"
} 2>&1
### expect
base64: extra operand 'a.txt'
Try 'base64 --help' for more information.
rc=1
### end

### operand_base64_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ base64 a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
base64: extra operand 'nope'
Try 'base64 --help' for more information.
rc=1
### end

### operand_base32_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ base32 nope a.txt; echo "rc=$?"
} 2>&1
### expect
base32: extra operand 'a.txt'
Try 'base32 --help' for more information.
rc=1
### end

### operand_base32_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ base32 a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
base32: extra operand 'nope'
Try 'base32 --help' for more information.
rc=1
### end

### operand_grep_a_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
grep a nope a.txt; echo "rc=$?"
### expect
a.txt:a
rc=2
### end

### operand_grep_a_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ grep a a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
a.txt:a
grep: nope: No such file or directory
rc=2
### end

### operand_egrep_a_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
egrep a nope a.txt; echo "rc=$?"
### expect
a.txt:a
rc=2
### end

### operand_egrep_a_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ egrep a a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
a.txt:a
grep: nope: No such file or directory
rc=2
### end

### operand_fgrep_a_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
fgrep a nope a.txt; echo "rc=$?"
### expect
a.txt:a
rc=2
### end

### operand_fgrep_a_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ fgrep a a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
a.txt:a
grep: nope: No such file or directory
rc=2
### end

### operand_sed_n_p_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sed -n p nope a.txt; echo "rc=$?"
### expect
a
rc=2
### end

### operand_sed_n_p_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
sed -n p a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=2
### end

### operand_awk_1_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
awk 1 nope a.txt; echo "rc=$?"
### expect
rc=2
### end

### operand_awk_1_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
awk 1 a.txt nope b.txt; echo "rc=$?"
### expect
a
rc=2
### end

### operand_stat_c_n_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
stat -c %n nope a.txt; echo "rc=$?"
### expect
a.txt
rc=1
### end

### operand_stat_c_n_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
stat -c %n a.txt nope b.txt; echo "rc=$?"
### expect
a.txt
b.txt
rc=1
### end

### operand_ls_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
ls nope a.txt; echo "rc=$?"
### expect
a.txt
rc=2
### end

### operand_ls_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
ls a.txt nope b.txt; echo "rc=$?"
### expect
a.txt
b.txt
rc=2
### end

### operand_tsort_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ tsort nope a.txt; echo "rc=$?"
} 2>&1
### expect
tsort: extra operand 'a.txt'
Try 'tsort --help' for more information.
rc=1
### end

### operand_tsort_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ tsort a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
tsort: extra operand 'nope'
Try 'tsort --help' for more information.
rc=1
### end

### operand_shuf_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ shuf nope a.txt; echo "rc=$?"
} 2>&1
### expect
shuf: extra operand 'a.txt'
Try 'shuf --help' for more information.
rc=1
### end

### operand_shuf_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ shuf a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
shuf: extra operand 'nope'
Try 'shuf --help' for more information.
rc=1
### end

### operand_iconv_f_utf_8_t_utf_8_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
iconv -f utf-8 -t utf-8 nope a.txt; echo "rc=$?"
### expect
a
rc=1
### end

### operand_iconv_f_utf_8_t_utf_8_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
iconv -f utf-8 -t utf-8 a.txt nope b.txt; echo "rc=$?"
### expect
a
b
rc=1
### end

### operand_rg_a_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
rg a nope a.txt; echo "rc=$?"
### expect
a.txt:a
rc=2
### end

### operand_rg_a_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
rg a a.txt nope b.txt; echo "rc=$?"
### expect
a.txt:a
rc=2
### end

### operand_find_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
find nope a.txt; echo "rc=$?"
### expect
a.txt
rc=1
### end

### operand_find_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
find a.txt nope b.txt; echo "rc=$?"
### expect
a.txt
b.txt
rc=1
### end

### operand_basenc_base64_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ basenc --base64 nope a.txt; echo "rc=$?"
} 2>&1
### expect
basenc: extra operand 'a.txt'
Try 'basenc --help' for more information.
rc=1
### end

### operand_basenc_base64_a_txt_nope_b_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ basenc --base64 a.txt nope b.txt; echo "rc=$?"
} 2>&1
### expect
basenc: extra operand 'nope'
Try 'basenc --help' for more information.
rc=1
### end

### operand_ls_l_nope_a_txt_wc_l
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
ls -l nope a.txt | wc -l
### expect
1
### end

### operand_ls_d_nope_d
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
ls -d nope d
### expect
d
### end

### operand_ls_r_nope_d
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
ls -R nope d
### expect
d:
x
### end

### operand_ls_nope_d
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
ls nope d
### expect
d:
x
### end

### operand_ls_txt_nope
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
ls *.txt nope
### expect
a.txt
b.txt
### end

### operand_wc_c_nope_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
wc -c nope a.txt
### expect
2 a.txt
2 total
### end

### operand_uniq_c_nope_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ uniq -c nope a.txt
} 2>&1
### expect
uniq: nope: No such file or directory
### end

### operand_mv_nope_b_txt_d_ls_d_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ mv nope b.txt d; ls d; echo rc=$?
} 2>&1
### expect
mv: cannot stat 'nope': No such file or directory
b.txt
x
rc=0
### end

### operand_mkdir_d_new_ls_d_new_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ mkdir d new; ls -d new; echo rc=$?
} 2>&1
### expect
mkdir: cannot create directory 'd': File exists
new
rc=0
### end

### operand_mkdir_p_a_txt_x_n2_ls_d_n2
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
mkdir -p a.txt/x n2; ls -d n2
### expect
n2
### end

### operand_chmod_600_nope_a_txt_stat_c_a_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ chmod 600 nope a.txt; stat -c %a a.txt
} 2>&1
### expect
chmod: cannot access 'nope': No such file or directory
600
### end

### operand_touch_nope_x_t_ls_t
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ touch nope/x t; ls t
} 2>&1
### expect
touch: cannot touch 'nope/x': No such file or directory
t
### end

### operand_rmdir_nope_d2_2_dev_null_mkdir_e_rmdir_nope_e_ls_d
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ rmdir nope d2 2>/dev/null; mkdir e; rmdir nope e; ls -d e
} 2>&1
### expect
rmdir: failed to remove 'nope': No such file or directory
ls: cannot access 'e': No such file or directory
### end

### operand_rm_nope_a_txt_ls
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ rm nope a.txt; ls
} 2>&1
### expect
rm: cannot remove 'nope': No such file or directory
b.txt
d
### end

### operand_rm_r_nope_d_ls
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ rm -r nope d; ls
} 2>&1
### expect
rm: cannot remove 'nope': No such file or directory
a.txt
b.txt
### end

### operand_cp_nope_a_txt_d_ls_d
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cp nope a.txt d; ls d
### expect
a.txt
x
### end

### operand_ln_s_a_txt_l1_ln_nope_a_txt_d_ls_d
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ ln -s a.txt l1; ln nope a.txt d; ls d
} 2>&1
### expect
ln: failed to access 'nope': No such file or directory
a.txt
x
### end

### operand_truncate_s_0_nope_x_a_txt_wc_c_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
truncate -s 0 nope/x a.txt; wc -c a.txt
### expect
0 a.txt
### end

### operand_unlink_nope_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ unlink nope; echo rc=$?
} 2>&1
### expect
unlink: cannot unlink 'nope': No such file or directory
rc=1
### end

### operand_install_nope_a_txt_d_ls_d
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ install nope a.txt d; ls d
} 2>&1
### expect
install: cannot stat 'nope': No such file or directory
a.txt
x
### end

### operand_tee_nope_x_out_a_txt_cat_out
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
tee nope/x out < a.txt; cat out
### expect
a
a
### end

### operand_chown_0_nope_a_txt_2_dev_null_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ chown 0 nope a.txt 2>/dev/null; echo rc=$?
} 2>&1
### expect
rc=1
### end

### operand_touch_r_nope_t2_ls_t2
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ touch -r nope t2; ls t2
} 2>&1
### expect
touch: failed to get attributes of 'nope': No such file or directory
ls: cannot access 't2': No such file or directory
### end

### operand_diff_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ diff nope a.txt; echo rc=$?
} 2>&1
### expect
diff: nope: No such file or directory
rc=2
### end

### operand_cmp_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ cmp nope a.txt; echo rc=$?
} 2>&1
### expect
cmp: nope: No such file or directory
rc=2
### end

### operand_comm_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ comm nope a.txt; echo rc=$?
} 2>&1
### expect
comm: nope: No such file or directory
rc=1
### end

### operand_join_nope_a_txt_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ join nope a.txt; echo rc=$?
} 2>&1
### expect
join: nope: No such file or directory
rc=1
### end

### operand_paste_nope_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ paste nope a.txt
} 2>&1
### expect
paste: nope: No such file or directory
### end

### operand_sort_m_nope_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ sort -m nope a.txt
} 2>&1
### expect
sort: cannot read: nope: No such file or directory
### end

### operand_split_l1_nope_ls
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
split -l1 nope; ls
### expect
a.txt
b.txt
d
### end

### operand_numfmt_from_iec_nope
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ numfmt --from=iec nope
} 2>&1
### expect
numfmt: invalid number: 'nope'
### end

### operand_md5sum_c_nope_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
md5sum -c nope; echo rc=$?
### expect
rc=1
### end

### operand_basename_nope_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ basename nope a.txt
} 2>&1
### expect
nope
### end

### operand_dirname_nope_x_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ dirname nope/x a.txt
} 2>&1
### expect
nope
.
### end

### operand_tar_cf_t_tar_nope_a_txt_tar_tf_t_tar_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ tar cf t.tar nope a.txt; tar tf t.tar; echo rc=$?
} 2>&1
### expect
tar: nope: Cannot stat: No such file or directory
tar: Exiting with failure status due to previous errors
a.txt
rc=0
### end

### operand_gzip_k_nope_a_txt_ls_a_txt_gz
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ gzip -k nope a.txt; ls a.txt.gz
} 2>&1
### expect
gzip: nope: No such file or directory
a.txt.gz
### end

### operand_xargs_cat_dev_null_printf_nope_na_txt_n_xargs_cat
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
xargs cat < /dev/null; printf 'nope\na.txt\n' | xargs cat
### expect
a
### end

### operand_grep_l_a_nope_a_txt_b_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
grep -l a nope a.txt b.txt
### expect
a.txt
### end

### operand_grep_l_a_nope_a_txt_b_txt_2
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
grep -L a nope a.txt b.txt
### expect
b.txt
### end

### operand_sed_i_s_a_a_nope_a_txt_cat_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ sed -i s/a/A/ nope a.txt; cat a.txt
} 2>&1
### expect
sed: can't read nope: No such file or directory
A
### end

### operand_awk_1_nope_a_txt_echo_rc_2
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
awk 1 nope a.txt; echo rc=$?
### expect
rc=2
### end

### operand_sort_nope_a_txt_echo_rc_2
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
{ sort nope a.txt; echo rc=$?
} 2>&1
### expect
sort: cannot read: nope: No such file or directory
rc=2
### end

### operand_cat_a_txt_nope_b_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cat a.txt nope b.txt
### expect
a
b
### end

### operand_tail_n1_nope_a_txt_b_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
tail -n1 nope a.txt b.txt
### expect
==> a.txt <==
a

==> b.txt <==
b
### end

### operand_source_nope_echo_after
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
source nope; echo after
### expect
after
### end

### operand_wc_l_nope_echo_rc
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
wc -l < nope; echo rc=$?
### expect
rc=1
### end

### operand_cat_nope_a_txt_echo_rc_2
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
cat < nope a.txt; echo rc=$?
### expect
rc=1
### end

### operand_du_nope_a_txt_cut_f2
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
du nope a.txt | cut -f2
### expect
a.txt
### end

### operand_find_nope_name_a_txt
printf 'a\n' > a.txt; printf 'b\n' > b.txt; mkdir d; touch d/x
find nope . -name a.txt
### expect
./a.txt
### end

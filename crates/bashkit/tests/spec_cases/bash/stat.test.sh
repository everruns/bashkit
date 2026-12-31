### stat_basic
# stat shows file information
echo "hello" > /tmp/stat_test.txt
stat /tmp/stat_test.txt | head -1
### expect
  File: /tmp/stat_test.txt
### end

### stat_format_name
# stat -c %n prints file name
echo "x" > /tmp/stat_name.txt
stat -c '%n' /tmp/stat_name.txt
### expect
/tmp/stat_name.txt
### end

### stat_format_size
# stat -c %s prints size
printf "abcde" > /tmp/stat_size.txt
stat -c '%s' /tmp/stat_size.txt
### expect
5
### end

### stat_format_type
# stat -c %F prints file type
mkdir -p /tmp/stat_dir
stat -c '%F' /tmp/stat_dir
### expect
directory
### end

### stat_format_type_regular
# stat -c %F on regular file
echo "x" > /tmp/stat_reg.txt
stat -c '%F' /tmp/stat_reg.txt
### expect
regular file
### end

### stat_nonexistent
### exit_code: 1
# stat on nonexistent file
stat /tmp/nonexistent_stat_xyz
### expect
### end

### stat_format_combined
# stat with combined format string
echo "hi" > /tmp/stat_combo.txt
stat -c '%n %F' /tmp/stat_combo.txt
### expect
/tmp/stat_combo.txt regular file
### end

### stat_unknown_flag_rejected
# Unknown long flag rejected with usage error
stat --no-such-flag /tmp/stat_combo.txt 2>/dev/null; echo "exit=$?"
### expect
exit=1
### end

### stat_missing_format_value
# -c without a value is a parse error
stat -c 2>/dev/null; echo "exit=$?"
### expect
exit=1
### end

### stat_filesystem_unsupported
### bash_diff: bashkit rejects --file-system (no VFS block-stat surface); GNU stat reports host filesystem stats
# --file-system isn't VFS-shaped; we surface that rather than silently no-op
stat -f /tmp/stat_combo.txt 2>/dev/null; echo "exit=$?"
### expect
exit=1
### end

### stat_quoted_name_and_link
# %N quotes the name and shows a symlink's target
cd /tmp && rm -f stn stl && touch stn && ln -s stn stl
stat -c '%N' stn stl
### expect
'stn'
'stl' -> 'stn'
### end

### stat_times
# %x %y are times in TZ, %X %Y seconds since the epoch
# In steps of 100 ns, the precision of times on Windows
cd /tmp && touch -d '2024-01-15 10:40:00.1234567 UTC' st_time
stat -c '%y|%Y' st_time
stat -c '%x|%X' st_time
stat -c '%n %s %y' st_time
TZ=America/Chicago stat -c '%y|%Y' st_time
TZ=CET-1 stat -c '%y|%Y' st_time
### expect
2024-01-15 10:40:00.123456700 +0000|1705315200
2024-01-15 10:40:00.123456700 +0000|1705315200
st_time 0 2024-01-15 10:40:00.123456700 +0000
2024-01-15 04:40:00.123456700 -0600|1705315200
2024-01-15 11:40:00.123456700 +0100|1705315200
### end

### stat_change_and_birth_times
# Change and creation cannot be set, so only their form is compared
cd /tmp && touch st_birth
stat -c '%z|%w' st_birth | sed 's/[0-9]/9/g'
stat -c '%Z|%W' st_birth | sed 's/[0-9]/9/g'
### expect
9999-99-99 99:99:99.999999999 +9999|9999-99-99 99:99:99.999999999 +9999
9999999999|9999999999
### end

### stat_time_before_1970
cd /tmp && touch -d '1969-12-31 23:59:58.25 UTC' st_old
stat -c '%y|%Y' st_old
### expect
1969-12-31 23:59:58.250000000 +0000|-2
### end

### stat_default_shows_modification_time
cd /tmp && touch -d '2024-07-15 10:40:00 UTC' st_default
TZ=Europe/Berlin stat st_default | grep Modify
### expect
Modify: 2024-07-15 12:40:00.000000000 +0200
### end

### stat_time_of_link
# Of the link itself, and of its target with -L
cd /tmp && touch -d @1705315200 st_target && ln -sf st_target st_link
stat -L -c %Y st_link
[ "$(stat -c %Y st_link)" = 1705315200 ] || echo other
### expect
1705315200
other
### end

### date_year_format
# Get just the year
year=$(date +%Y)
echo "$year" | grep -qE '^[0-9]{4}$' && echo "valid"
### expect
valid
### end

### date_iso_format
# Get ISO date format
date +%Y-%m-%d | grep -qE '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_time_format
# Get time format
date +%H:%M:%S | grep -qE '^[0-9]{2}:[0-9]{2}:[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_epoch
# Get epoch seconds
epoch=$(date +%s)
[ ${#epoch} -ge 10 ] && echo "valid"
### expect
valid
### end

### date_day_format
# Day of month
date +%d | grep -qE '^[0-3][0-9]$' && echo "valid"
### expect
valid
### end

### date_month_format
# Month number
date +%m | grep -qE '^[0-1][0-9]$' && echo "valid"
### expect
valid
### end

### date_hour_format
# Hour (24h)
date +%H | grep -qE '^[0-2][0-9]$' && echo "valid"
### expect
valid
### end

### date_minute_format
# Minute
date +%M | grep -qE '^[0-5][0-9]$' && echo "valid"
### expect
valid
### end

### date_second_format
# Second
date +%S | grep -qE '^[0-6][0-9]$' && echo "valid"
### expect
valid
### end

### date_weekday_short
# Short weekday name
date +%a | grep -qE '^(Mon|Tue|Wed|Thu|Fri|Sat|Sun)$' && echo "valid"
### expect
valid
### end

### date_weekday_full
# Full weekday name
date +%A | grep -qE '^(Monday|Tuesday|Wednesday|Thursday|Friday|Saturday|Sunday)$' && echo "valid"
### expect
valid
### end

### date_month_short
# Short month name
date +%b | grep -qE '^(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)$' && echo "valid"
### expect
valid
### end

### date_month_full
# Full month name
date +%B | grep -qE '^(January|February|March|April|May|June|July|August|September|October|November|December)$' && echo "valid"
### expect
valid
### end

### date_12hour
# 12-hour format
date +%I | grep -qE '^(0[1-9]|1[0-2])$' && echo "valid"
### expect
valid
### end

### date_ampm
# AM/PM indicator
date +%p | grep -qE '^(AM|PM)$' && echo "valid"
### expect
valid
### end

### date_day_of_year
# Day of year
date +%j | grep -qE '^[0-3][0-9][0-9]$' && echo "valid"
### expect
valid
### end

### date_week_number
# Week number
date +%U | grep -qE '^[0-5][0-9]$' && echo "valid"
### expect
valid
### end

### date_combined_format
# Multiple format specifiers
date +"%Y-%m-%d %H:%M:%S" | grep -qE '^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_literal_percent
# Literal percent
date +%% | grep -qE '^%$' && echo "valid"
### expect
valid
### end

### date_rfc_format
# RFC 2822 format
date -R | grep -qE '^[A-Z][a-z]{2},' && echo "valid"
### expect
valid
### end

### date_iso_flag
# ISO 8601 format
date -I | grep -qE '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_utc_flag
date -u +%Z | grep -qE '^UTC$' && echo "valid"
### expect
valid
### end

### date_date_string
date -d '2024-01-15T12:00:00' +%Y-%m-%d
### expect
2024-01-15
### end

### date_relative_yesterday
date -d 'yesterday' +%Y-%m-%d | grep -qE '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_relative_tomorrow
date -d 'tomorrow' +%Y-%m-%d | grep -qE '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_next_weekday
date -d 'next monday' '+%u %T'
### expect
1 00:00:00
### end

### date_unknown_word_is_invalid
date -d 'next blursday' 2>/dev/null || echo invalid
### expect
invalid
### end

### date_set_time
### skip: date -s (set time) not implemented and requires privileges
date -s '2024-01-01 12:00:00' 2>/dev/null || echo "skip"
### expect
skip
### end

### date_timezone
TZ=UTC date +%Z
### expect
UTC
### end

### date_nanoseconds
# Nanoseconds format
date +%N | grep -qE '^[0-9]{9}$' && echo "valid"
### expect
valid
### end

### date_century
# Century
date +%C | grep -qE '^[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_day_space_padded
# Day space-padded
date +%e | grep -qE '^[ 1-3][0-9]$' && echo "valid"
### expect
valid
### end

### date_weekday_number
# Day of week (0-6, Sunday=0)
date +%w | grep -qE '^[0-6]$' && echo "valid"
### expect
valid
### end

### date_relative_days_ago
date -d '30 days ago' +%Y-%m-%d | grep -qE '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_relative_epoch
date -d '@0' +%Y-%m-%d
### expect
1970-01-01
### end

### date_compound_date_minus_days
date -d '2024-06-15 - 30 days' +%Y-%m-%d
### expect
2024-05-16
### end

### date_iso_without_seconds
date -u -d '2026-10-08 14:30' '+%F %T'
### expect
2026-10-08 14:30:00
### end

### date_iso_zone_suffix
# Named zones, Z, and git's %ci numeric offset
date -u -d '2026-10-08 14:30:15 UTC' '+%F %T'
date -u -d '2026-10-08T14:30Z' '+%F %T'
date -u -d '2026-10-08 14:30:15 +0200' '+%F %T'
### expect
2026-10-08 14:30:15
2026-10-08 14:30:00
2026-10-08 12:30:15
### end

### date_compound_date_plus_days
date -d '2024-01-15 + 30 days' +%Y-%m-%d
### expect
2024-02-14
### end

### date_compound_epoch_minus_day
### bash_diff: GNU date doesn't support @epoch with compound modifiers
date -d '@1700000000 - 1 day' +%s
### expect
1699913600
### end

### date_compound_yesterday_plus_hours
date -d 'yesterday + 12 hours' +%Y-%m-%d | grep -qE '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' && echo "valid"
### expect
valid
### end

### date_rfc2822_input
# Parse an RFC 2822 date string via --date
date +"%B %d, %Y" --date="Mon, 06 Apr 2026 12:00:00 +0000"
### expect
April 06, 2026
### end

### date_rfc2822_input_epoch
# Parse an RFC 2822 date string and output as epoch
date +%s --date="Wed, 01 Jan 2020 00:00:00 +0000"
### expect
1577836800
### end

### date_ref_relative_path
# date -r should work with relative paths after cd (issue #1225)
mkdir -p /tmp/datetest
echo "test" > /tmp/datetest/myfile.txt
cd /tmp/datetest
date -r myfile.txt +%Y | grep -qE '^[0-9]{4}$' && echo "valid"
### expect
valid
### end

### date_ref_dot_relative_path
# date -r should work with ./relative paths (issue #1225)
mkdir -p /tmp/datetest2
echo "test" > /tmp/datetest2/file.txt
cd /tmp/datetest2
date -r ./file.txt +%Y | grep -qE '^[0-9]{4}$' && echo "valid"
### expect
valid
### end

### date_calendar_months
# Months and years are calendar units, not 30 and 365 days
date -d '2026-03-15 + 1 month' +%F
date -d '2026-03-15 - 1 month' +%F
date -d '2026-01-15 + 14 months' +%F
date -d '2024-12-22 + 1 year' +%F
date -d '2026-12-22 - 10 years' +%F
### expect
2026-04-15
2026-02-15
2027-03-15
2025-12-22
2016-12-22
### end

### date_calendar_month_overflow
# A day the target month lacks carries over into the next month
date -d '2026-01-31 + 1 month' +%F
date -d '2024-02-29 + 1 year' +%F
### expect
2026-03-03
2025-03-01
### end

### date_modifier_sign_without_space
date -d '2026-12-22 +10 days' +%F
date -d '2026-12-22 -10 days' +%F
date -d '2026-12-22 +2weeks' +%F
date -d '2026-12-22 10 days ago' +%F
date -d '2026-12-22 10:00 3 hours' '+%F %H:%M'
### expect
2027-01-01
2026-12-12
2027-01-05
2026-12-12
2026-12-22 13:00
### end

### date_several_modifiers
# The last day of a month
date -d '2026-02-01 +1 month -1 day' +%F
date -d '2026-12-22 1 year 2 months ago +3 hours' '+%F %H:%M'
### expect
2026-02-28
2027-10-22 03:00
### end

### date_calendar_units_keep_wall_clock
export TZ=America/New_York
date -d '2026-03-07 12:00 1 day' '+%F %T %z'
date -d '2026-03-07 12:00 24 hours' '+%F %T %z'
date -d '2026-02-08 02:30 1 month' '+%F %T %z'
date -d '2026-01-31 23:00 -0800 + 1 month' '+%F %T %z'
### expect
2026-03-08 12:00:00 -0400
2026-03-08 13:00:00 -0400
2026-03-08 03:30:00 -0400
2026-03-04 02:00:00 -0500
### end

### date_signed_offset_after_time_is_invalid
### bash_diff: GNU date reads `+2` here as a UTC offset and `days` as one day
date -d '2026-12-22 10:00 +2 days' +%F
### exit_code: 1
### expect
### end

### date_tz_offset
# The offset is what has to be added to local time to get UTC
for tz in CET-1 EST5 EST+5 UTC0 UTC+3 IST-5:30 '<+0330>-3:30' '<-03>3'; do
  TZ=$tz date -d @0 '+%F %H:%M %Z %z'
done
### expect
1970-01-01 01:00 CET +0100
1969-12-31 19:00 EST -0500
1969-12-31 19:00 EST -0500
1970-01-01 00:00 UTC +0000
1969-12-31 21:00 UTC -0300
1970-01-01 05:30 IST +0530
1970-01-01 03:30 +0330 +0330
1969-12-31 21:00 -03 -0300
### end

### date_tz_offset_and_dst_name
# Without a rule, daylight saving time has the dates of the USA
TZ=CET-1CEST date -d @0 +%H
for tz in CET-1CEST PST8PDT NST3:30NDT AAA-2BBB-4; do
  TZ=$tz date -d @1705315200 '+%F %H:%M %Z %z'
  TZ=$tz date -d @1721040000 '+%F %H:%M %Z %z'
done
### expect
01
2024-01-15 11:40 CET +0100
2024-07-15 12:40 CEST +0200
2024-01-15 02:40 PST -0800
2024-07-15 03:40 PDT -0700
2024-01-15 07:10 NST -0330
2024-07-15 08:10 NDT -0230
2024-01-15 12:40 AAA +0200
2024-07-15 14:40 BBB +0400
### end

### date_tz_rule
# The last second before each change and the first one after it
export TZ=CET-1CEST,M3.5.0,M10.5.0/3
for t in 1711846799 1711846800 1729990799 1729990800; do date -d @$t '+%F %T %Z'; done
TZ=AEST-10AEDT,M10.1.0,M4.1.0/3 date -d @1705315200 '+%F %T %Z'
TZ=IST-1GMT0,M10.5.0,M3.5.0/1 date -d @1705315200 '+%F %T %Z'
date -d '2024-07-15 12:00' +%s
### expect
2024-03-31 01:59:59 CET
2024-03-31 03:00:00 CEST
2024-10-27 02:59:59 CEST
2024-10-27 02:00:00 CET
2024-01-15 21:40:00 AEDT
2024-01-15 10:40:00 GMT
1721037600
### end

### date_tz_none_or_invalid
# No zone and an invalid one are UTC, without an error
unset TZ; TZ=UTC date -d @0 '+%H %Z %z'
for tz in '' Not/A_Zone A-1 5 -1 CET- 'CET -1'; do TZ=$tz date -d @0 '+%H %z'; done
### expect
00 UTC +0000
00 +0000
00 +0000
00 +0000
00 +0000
00 +0000
00 +0000
00 +0000
### end

### date_tz_empty_has_the_name_utc
### bash_diff: glibc says Universal if the zone file of that name is missing, as on Ubuntu 24.04 without tzdata-legacy
TZ= date -d @0 '+%H %Z %z'
### expect
00 UTC +0000
### end

### date_tz_offset_in_other_commands
# ls -l is in date_timezone_tests.rs, because its layout differs
cd /tmp && export TZ=CET-1CEST
touch -d @1705315200 tz_file
date -r tz_file +%H:%M
stat -c %y tz_file
find tz_file -printf '%TH:%TM %T@\n'
printf '%(%H:%M %Z)T\n' 1705315200
touch -t 202401151140 tz_file && stat -c %Y tz_file
### expect
11:40
2024-01-15 11:40:00.000000000 +0100
11:40 1705315200.0000000000
11:40 CET
1705315200
### end

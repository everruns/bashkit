# Endless devices (#3159): a reader that says how much it wants gets exactly
# that from /dev/zero and /dev/urandom; a streaming reader is never cut short
# in silence. Expected output recorded from GNU bash 5.2.

### endless_device_head_c_4000000_dev_zero_wc_c
{ head -c 4000000 /dev/zero | wc -c
} 2>&1
### expect
4000000
### end

### endless_device_head_c_1048576_dev_zero_wc_c_head_c_1048577_dev_ze
{ head -c 1048576 /dev/zero | wc -c; head -c 1048577 /dev/zero | wc -c
} 2>&1
### expect
1048576
1048577
### end

### endless_device_head_c_4000000_dev_zero_z_echo_rc_wc_c_z
{ head -c 4000000 /dev/zero > z; echo "rc=$?"; wc -c < z
} 2>&1
### expect
rc=0
4000000
### end

### endless_device_cat_dev_zero_head_c_4000000_wc_c
{ cat /dev/zero | head -c 4000000 | wc -c
} 2>&1
### expect
4000000
### end

### endless_device_tr_0_x_dev_zero_head_c_4000000_wc_c
{ tr '\0' x < /dev/zero | head -c 4000000 | wc -c
} 2>&1
### expect
4000000
### end

### endless_device_head_c_2000000_dev_urandom_wc_c
{ head -c 2000000 /dev/urandom | wc -c
} 2>&1
### expect
2000000
### end

### endless_device_head_c_8192_dev_urandom_wc_c_head_c_8193_dev_urand
{ head -c 8192 /dev/urandom | wc -c; head -c 8193 /dev/urandom | wc -c
} 2>&1
### expect
8192
8193
### end

### endless_device_head_c_100000_dev_random_wc_c
{ head -c 100000 /dev/random | wc -c
} 2>&1
### expect
100000
### end

### endless_device_head_c_12000_dev_urandom_base64_w0_wc_c
{ head -c 12000 /dev/urandom | base64 -w0 | wc -c
} 2>&1
### expect
16000
### end

### endless_device_od_an_n_20000_tx1_dev_urandom_wc_w
{ od -An -N 20000 -tx1 /dev/urandom | wc -w
} 2>&1
### expect
20000
### end

### endless_device_dd_if_dev_zero_bs_1000_count_4000_2_dev_null_wc_c_
{ dd if=/dev/zero bs=1000 count=4000 2>/dev/null | wc -c; dd if=/dev/urandom bs=1000 count=20 2>/dev/null | wc -c
} 2>&1
### expect
4000000
20000
### end

### endless_device_head_c_1000000_dev_zero_wc_c_head_c_1000_dev_urand
{ head -c 1000000 /dev/zero | wc -c; head -c 1000 /dev/urandom | wc -c
} 2>&1
### expect
1000000
1000
### end

### endless_device_head_c_3000000_dev_zero_wc_c
{ head -c 3000000 < /dev/zero | wc -c
} 2>&1
### expect
3000000
### end

### endless_device_head_c_20000_dev_urandom_wc_c
{ head -c 20000 < /dev/urandom | wc -c
} 2>&1
### expect
20000
### end

### endless_device_head_n_3_dev_urandom_wc_l
{ head -n 3 /dev/urandom | wc -l
} 2>&1
### expect
3
### end

### endless_device_head_n_3_dev_urandom_wc_l_2
{ head -n 3 < /dev/urandom | wc -l
} 2>&1
### expect
3
### end

### endless_device_tr_dc_a_z_dev_urandom_head_c_20000_wc_c
{ tr -dc a-z < /dev/urandom | head -c 20000 | wc -c
} 2>&1
### expect
20000
### end

### endless_device_cat_dev_urandom_head_c_30000_wc_c
{ cat /dev/urandom | head -c 30000 | wc -c
} 2>&1
### expect
30000
### end

### endless_device_od_an_n_20000_tx1_dev_urandom_wc_w_2
{ od -An -N 20000 -tx1 < /dev/urandom | wc -w
} 2>&1
### expect
20000
### end

### endless_device_hexdump_n_20000_e_1_1_02x_dev_urandom_wc_c
hexdump -n 20000 -e '1/1 "%02x"' /dev/urandom | wc -c
### expect
0
### end

### endless_device_cd_dev_head_c_2000000_zero_wc_c
{ cd /dev && head -c 2000000 zero | wc -c
} 2>&1
### expect
2000000
### end

### endless_device_ln_s_dev_zero_zz_head_c_2000000_zz_wc_c
{ ln -s /dev/zero zz; head -c 2000000 zz | wc -c
} 2>&1
### expect
2000000
### end

### endless_device_head_c_0_dev_urandom_wc_c
{ head -c 0 /dev/urandom | wc -c
} 2>&1
### expect
0
### end

### endless_device_head_c_100_dev_zero_od_an_c_head_2
{ head -c 100 /dev/zero | od -An -c | head -2
} 2>&1
### expect
  \0  \0  \0  \0  \0  \0  \0  \0  \0  \0  \0  \0  \0  \0  \0  \0
*
### end

### endless_device_od_an_n_20000_tx1_dev_urandom_wc_w_3
{ od -An -N 20000 -tx1 < /dev/urandom | wc -w
} 2>&1
### expect
20000
### end

### endless_device_od_an_n20_j_5_tx1_dev_zero
{ od -An -N20 -j 5 -tx1 < /dev/zero
} 2>&1
### expect
 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
 00 00 00 00
### end

### endless_device_od_read_bytes_8_an_tx1_dev_zero
{ od --read-bytes=8 -An -tx1 < /dev/zero
} 2>&1
### expect
 00 00 00 00 00 00 00 00
### end

### endless_device_printf_abcdefgh_od_an_n_4_c
{ printf 'abcdefgh' | od -An -N 4 -c
} 2>&1
### expect
   a   b   c   d
### end

### endless_device_yes_od_an_n_6_c
{ yes | od -An -N 6 -c
} 2>&1
### expect
   y  \n   y  \n   y  \n
### end

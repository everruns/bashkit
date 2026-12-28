# Writing to a file keeps its mode; a copy and tar take it along (#3251)
# Expected output recorded from bash 5.2.21.

### writers_keep_the_mode
echo x > g; for c in 'echo a > f' 'echo b >> f' 'echo q | tee f > /dev/null' 'cp g f' 'sed -i s/x/y/ f' ': > f' 'dd if=g of=f status=none' 'truncate -s 0 f' 'sort -o f g' 'touch f' 'echo a >| f' 'cat g &> f' 'cat g 1<> f' 'exec 5> f; echo a >&5; exec 5>&-'; do rm -f f; echo o > f; chmod 750 f; eval "$c"; echo "$(stat -c %a f) $c"; done
### expect
750 echo a > f
750 echo b >> f
750 echo q | tee f > /dev/null
750 cp g f
750 sed -i s/x/y/ f
750 : > f
750 dd if=g of=f status=none
750 truncate -s 0 f
750 sort -o f g
750 touch f
750 echo a >| f
750 cat g &> f
750 cat g 1<> f
750 exec 5> f; echo a >&5; exec 5>&-
### end

### new_names_take_the_mode_of_the_source
echo a > f; chmod 751 f; cp f a; mv f b; stat -c %a a b; install -m 700 a c; stat -c %a c
### expect
751
751
700
### end

### through_a_link
echo a > f; chmod 640 f; ln -s f l; echo z > l; stat -c %a f; cat f
### expect
640
z
### end

### a_script_stays_executable
echo 'echo one' > s; chmod +x s; ./s; echo 'echo two' > s; ./s
### expect
one
two
### end

### tar_restores_modes
umask 022; mkdir d; echo a > d/a; echo b > d/b; chmod 751 d/a; chmod 700 d; tar cf t d; rm -r d; tar xf t; stat -c '%a %n' d d/a d/b
### expect
700 d
751 d/a
644 d/b
### end

### tar_restores_special_bits_with_p
umask 022; mkdir d; echo a > d/a; chmod 4751 d/a; chmod 1777 d; tar czf t d; rm -r d; tar xzpf t; stat -c '%a %n' d d/a; tar tvf t | cut -c1-10
### expect
1777 d
4751 d/a
drwxrwxrwt
-rwsr-x--x
### end

### tar_umask
umask 000; echo a > a; chmod 666 a; tar cf t a; rm a; umask 027; tar --no-same-permissions -xf t; stat -c %a a
### expect
640
### end

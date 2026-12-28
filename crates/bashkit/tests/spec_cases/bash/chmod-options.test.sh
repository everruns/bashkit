# chmod options, special bits and messages
# Expected output recorded from bash 5.2.21.

### recursive
umask 022; mkdir -p d/e; touch d/f d/e/g; chmod -R 700 d; stat -c '%a %n' d d/f d/e d/e/g; chmod -R u+x,go-r,go+X d; stat -c '%a %n' d d/f d/e d/e/g
### expect
700 d
700 d/f
700 d/e
700 d/e/g
711 d
711 d/f
711 d/e
711 d/e/g
### end

### verbose
umask 022; touch f; chmod -v 600 f; chmod -v 600 f; chmod -c 600 f; chmod -c 644 f; chmod -v u+x f
### expect
mode of 'f' changed from 0644 (rw-r--r--) to 0600 (rw-------)
mode of 'f' retained as 0600 (rw-------)
mode of 'f' changed from 0600 (rw-------) to 0644 (rw-r--r--)
mode of 'f' changed from 0644 (rw-r--r--) to 0744 (rwxr--r--)
### end

### option_order
umask 022; touch f; mkdir d; chmod 700 -R d; stat -c %a d; chmod -w f; stat -c %a f; chmod -- -r f; stat -c %a f; chmod f u=rw 2>&1 | sed "s/[‘’]/'/g"; stat -c %a f
### expect
700
444
0
chmod: invalid mode: 'f'
Try 'chmod --help' for more information.
0
### end

### reference
umask 022; touch f; mkdir d; chmod 751 d; chmod --reference=d f; stat -c %a f; chmod --refe d f; echo $?
### expect
751
0
### end

### errors
touch f; chmod 600 nope f 2>&1; echo $?; stat -c %a f; chmod -f 600 nope; echo $?; { chmod zz f; echo $?; chmod 999 f; echo $?; } 2>&1 | sed "s/[‘’]/'/g"
### expect
chmod: cannot access 'nope': No such file or directory
1
600
1
chmod: invalid mode: 'zz'
Try 'chmod --help' for more information.
1
chmod: invalid mode: '999'
Try 'chmod --help' for more information.
1
### end

### special_bits
umask 022; touch f; mkdir d s; chmod 1777 d; chmod 4755 f; chmod g+s s; stat -c '%A %a' d f s; ls -ld d f s | cut -c1-10; chmod 755 s; stat -c %a s; chmod g-s s; stat -c %a s; chmod u=rwx,g=u,o= f; stat -c %a f
### expect
drwxrwxrwt 1777
-rwsr-xr-x 4755
drwxr-sr-x 2755
drwxrwxrwt
-rwsr-xr-x
drwxr-sr-x
2755
755
770
### end

### umask_and_symbolic_modes
touch g; chmod 600 g; umask 077; chmod +rwx g; stat -c %a g; chmod =rx g; stat -c %a g
### expect
700
500
### end

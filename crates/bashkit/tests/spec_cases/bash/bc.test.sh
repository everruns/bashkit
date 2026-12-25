### bc_basic_addition
# bc basic addition
echo "1+2" | bc
### expect
3
### end

### bc_subtraction
# bc subtraction
echo "10-3" | bc
### expect
7
### end

### bc_multiplication
# bc multiplication
echo "6*7" | bc
### expect
42
### end

### bc_division_integer
# bc integer division (scale=0)
echo "10/3" | bc
### expect
3
### end

### bc_scale_division
# bc with scale for decimal division
echo "scale=2; 10/3" | bc
### expect
3.33
### end

### bc_power
# bc exponentiation
echo "2^10" | bc
### expect
1024
### end

### bc_parentheses
# bc with parentheses
echo "(2+3)*4" | bc
### expect
20
### end

### bc_financial
# bc financial calculation with scale
echo "scale=2; 100.50 * 1.0825" | bc
### expect
108.7912
### end

### bc_multiple_expressions
# bc handles multiple expressions
printf "1+1\n2+2\n3+3\n" | bc
### expect
2
4
6
### end

### bc_negative
# bc negative numbers
echo "-5+3" | bc
### expect
-2
### end

### bc_modulo
# bc modulo
echo "10%3" | bc
### expect
1
### end

### bc_variable
# bc variable assignment and use
printf "x=5\nx*2\n" | bc
### expect
10
### end

### bc_comparison
# bc comparison operators
echo "5==5" | bc
### expect
1
### end

### bc_sqrt
# bc sqrt function
echo "scale=4; sqrt(2)" | bc
### expect
1.4142
### end

### bc_divide_by_zero
### bash_diff: VFS bc returns exit 1 on divide by zero; real bc returns exit 0 with stderr
### exit_code: 1
# bc divide by zero error
echo "1/0" | bc
### expect
### end

### bc_literals_keep_their_digits
# numbers carry their own scale (issue 3190)
for e in '1.5+2.25' '3.7' '1.50' '.5' '0.1+0.2' '2-0.5' '-0.25' '0.00'; do echo "$e" | bc; done
### expect
3.75
3.7
1.50
.5
.3
1.5
-.25
0
### end

### bc_operator_scales
# each operator has its own result scale, and extra digits are cut off
for e in '1.5*2.25' 'scale=2; 1.5*2.25' '5.5%2' 'scale=2; 5%3' '10/4' 'scale=2; 2/3' 'scale=2; -2/3' 'scale=2; 10/3*3' '1.5^3' 'scale=4; 2^-3' '1.25^0'; do echo "$e" | bc; done
### expect
3.37
3.37
1.5
.02
2
.66
-.66
9.99
3.3
.1250
1
### end

### bc_exact_big_numbers
# results past a float or a 64-bit integer stay exact
printf '%s\n' '2^100' '12345678901234567890+1' 'scale=20; 1/3' '123456789.123456789*2' '2^63' | bc
### expect
1267650600228229401496703205376
12345678901234567891
.33333333333333333333
246913578.246913578
9223372036854775808
### end

### bc_wraps_long_numbers
# long results are split at 70 columns unless BC_LINE_LENGTH=0
echo '2^300' | bc
echo '2^300' | BC_LINE_LENGTH=0 bc
### expect
20370359763344860862684456884093781610514683936659362506361404493543\
81299763336706183397376
2037035976334486086268445688409378161051468393665936250636140449354381299763336706183397376
### end

### bc_scale_assignment_forms
# scale takes spaces and expressions
echo 'scale = 2; 1/3' | bc
echo 'scale=1+2; 1/3; scale' | bc
### expect
.33
.333
3
### end

### bc_functions
# sqrt, length and scale functions
printf '%s\n' 'sqrt(2.25)' 'sqrt(16)' 'length(12.30)' 'length(.005)' 'scale(1.234)' | bc
### expect
1.50
4
4
3
3
### end

### bc_math_library
# -l results are exact to the last digit
printf '%s\n' '4*a(1)' 'e(1)' 'l(10)' 's(1)' 'c(1)' 'e(-2)' 'a(-3)' 's(100)' | bc -l
### expect
3.14159265358979323844
2.71828182845904523536
2.30258509299404568401
.84147098480789650665
.54030230586813971740
.13533528323661269189
-1.24904577239825442582
-.50636564110975879365
### end

### bc_input_base
echo 'ibase=2;101;19;A;.1;10.01;ibase=A;ibase;ibase=16;FF' | bc
### expect
5
3
10
.5
2.25
10
255
### end

### bc_output_base
echo 'obase=16;255;10.5;0.50;-10.00;obase=2;.1' | bc
### expect
FF
A.8
.80
-A.00
.0001
### end

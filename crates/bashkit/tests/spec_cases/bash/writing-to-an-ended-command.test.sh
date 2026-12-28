# A write that nobody can read any more is reported (#3251)
# Expected output recorded from bash 5.2.21.

### descriptor_of_an_ended_command
trap '' PIPE; exec 5> >(true); sleep 0.2; { echo a >&5; echo $?; } 2>&1 | sed 's/^.*line [0-9]*: //'; exec 5>&-; echo end
### expect
echo: write error: Broken pipe
1
end
### end

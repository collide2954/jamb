#!/bin/sh
# Takes the place of jamb-controls, and writes the name of the panel into a file of the test.
echo "$*" >>"$JAMB_TEST/panel"

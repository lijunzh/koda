#!/bin/sh
# Stands in for the reader of the Mac's apps (`mac/Reader.swift`): it answers
# each question with the same made-up calendars and events.
question=$(cat)
case "$question" in
*'"events"'*)
  cat <<'JSON'
{"access":"granted","events":[
{"title":"Dentist","calendar":"cal-home","start":"2027-01-05T08:00:00-06:00","end":"2027-01-05T08:45:00-06:00","allDay":false,"link":"ical://ekevent/E1?method=show&options=more","location":"Main St 12"},
{"title":"Swimming","calendar":"cal-home","start":"2027-01-07T17:00:00-06:00","end":"2027-01-07T18:00:00-06:00","allDay":false,"link":"ical://ekevent/20270107T230000Z/E2?method=show&options=more","repeats":true},
{"title":"NOT-PICKED","calendar":"cal-other","start":"2027-01-07T17:00:00-06:00","end":"2027-01-07T18:00:00-06:00","allDay":false,"link":"ical://ekevent/E3?method=show&options=more"}
]}
JSON
  ;;
*)
  cat <<'JSON'
{"access":"granted","calendars":[
{"id":"cal-other","name":"Work","account":"Exchange"},
{"id":"cal-home","name":"Home","account":"iCloud"}
]}
JSON
  ;;
esac

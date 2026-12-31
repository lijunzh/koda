#!/bin/sh
# Stands in for the reader of the Mac's apps (`mac/main.swift`): it answers
# each question with the same made-up calendars and events. A copy of it with a
# file `access` beside it says that of macOS's permission, and `answer` what the
# user says when macOS asks them.
question=$(cat)
here=$(dirname "$0")
access=granted
[ -f "$here/access" ] && access=$(cat "$here/access")
case "$question" in
*'"askForCalendars"'*)
  if [ "$access" = notAsked ] && [ -f "$here/answer" ]; then
    access=$(cat "$here/answer")
    printf '%s' "$access" > "$here/access"
  fi
  ;;
esac
if [ "$access" != granted ]; then
  printf '{"access":"%s"}' "$access"
  exit
fi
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
*'"mailAccounts"'*)
  cat <<'JSON'
{"access":"granted","accounts":[
{"id":"acc-mine","name":"iCloud","address":"me@example.com"},
{"id":"acc-other","name":"Others","address":"other@example.com"}
]}
JSON
  ;;
*'"mailTexts"'*)
  # "Subject: Trip form", and the form is due on Wednesday; the other isn't picked.
  cat <<'JSON'
{"access":"granted","texts":[
{"id":1,"account":"acc-mine","cut":false,"source":"U3ViamVjdDogVHJpcCBmb3JtDQoNClBsZWFzZSBzZW5kIGl0IGJ5IFdlZG5lc2RheS4NCg=="},
{"id":3,"account":"acc-other","cut":false,"source":"U3ViamVjdDogTk9ULVBJQ0tFRA0KDQpOT1QtUElDS0VEDQo="}
]}
JSON
  ;;
*'"mail"'*'"unanswered":true,"unread":true'*)
  cat <<'JSON'
{"access":"granted","total":1,"mail":[
{"id":1,"account":"acc-mine","from":"The School","address":"office@school.example","subject":"Trip form","date":"2027-01-06T08:00:00-06:00","read":false,"answered":false,"inbox":true,"summary":"Please send it","link":"message://%3Ctrip%40school.example%3E"},
{"id":3,"account":"acc-other","from":"X","address":"x@example.com","subject":"NOT-PICKED","date":"2027-01-05T08:00:00-06:00","read":true,"answered":false,"inbox":true,"summary":"","link":""}
]}
JSON
  ;;
*'"messagesAccess"'*)
  printf '{"access":"granted"}'
  ;;
*'"messages"'*)
  cat <<'JSON'
{"access":"granted","conversations":[
{"with":"Dana","people":["Dana"],"addresses":["+15551234567"],"group":false,"answered":false,"unknownSender":false,"link":"imessage://+15551234567","messages":[{"from":"Dana","date":"2027-01-10T14:02:00-06:00","text":"Can we do Saturday at 2?","attached":0,"unread":true,"reactions":[]}]},
{"with":"Sam","people":["Sam"],"addresses":["sam@example.com"],"group":false,"answered":true,"unknownSender":false,"link":"","messages":[{"date":"2027-01-09T14:02:00-06:00","text":"See you","attached":0,"unread":false,"reactions":[]}]}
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

# Release 0.74.38 — Native-feel browser, Google through the connector

## Browser
- The desktop live view uses the server's frame stream, with adaptive quality
  and screenshot polling as fallback.
- Hover, drag, right/double/triple click, modifier shortcuts, text selection,
  two-axis scrolling, paste and IME, and copy from the page to your PC.
- The page resizes to the pane while you have control.
- Loading bar, page cursor, popups as tabs, page dialogs, file upload, and
  downloads saved to the Library and your PC.

## Bots
- New tools `browser_mouse`, `browser_drag`, `browser_select_text`,
  `browser_copy`, `browser_dialog`; click, press, scroll, hover and download
  accept coordinates, chords and offers.
- Human takeover still blocks bot input and existing approvals are unchanged.
  A bot that asks before `browser_click` also asks before `browser_mouse`,
  `browser_drag` and `browser_dialog`.

## Sign-in
- Cards for LinkedIn, Instagram, X and Facebook: Signed in, Needs you, Refused
  by site. Status is unknown until checked after a server start.
- Google refuses the server browser, so Google and YouTube were removed from
  browser sign-in. Use the Google connector for Gmail, Drive and Calendar.
  There is no YouTube connection in this release.
- No stealth, CAPTCHA solving or cookie import was added. Sites may restrict
  automated activity in their terms.

## Upgrade
Update the server and the desktop together for the full feature set; a newer
desktop falls back to basic input on an older server.

## Verification note
Tests use fake and scripted browsers. Live sites, the desktop UI and a server
deployment were not exercised.

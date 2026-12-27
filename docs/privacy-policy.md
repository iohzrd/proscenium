# Privacy Policy

Last updated: 2026-12-26

This policy describes the data the Proscenium app processes, where that data is sent, and the choices you have. Proscenium is developed by an individual developer ("we", "us"). Contact: [CONTACT EMAIL].

## Summary

- Proscenium has no central account system. Your identity is a key pair created and stored on your device.
- Content you publish is sent from your device to the devices of other users. We do not receive it unless you register with a discovery server we operate.
- The app contains no advertising, analytics or tracking code. We do not sell or share data for advertising.
- Registration with a discovery server is optional.

## Data stored on your device

The app stores the following in its private storage on your device:

- your identity: the recovery phrase, the master key derived from it, and a key for each device;
- your profile, posts, replies, likes, reposts, bookmarks, follows, followers, and the users you muted or blocked;
- direct messages you sent and received, and media files;
- the text of posts you began and have not sent (drafts), which is not sent to anyone;
- content received from other users;
- settings and diagnostic logs.

You can add more accounts in Preferences. Each account is a separate identity whose data is stored separately in the same private storage, and the app keeps a list of the accounts with the name and the public key of each. One account runs at a time. The accounts of one device connect from the same IP address, so a device or a server that sees two of them can tell that they may belong together.

This data is excluded from Android cloud backups and device-to-device transfers. Uninstalling the app deletes it from the device. "Delete all data" in Preferences deletes the data of the account in use from the device except your identity (recovery phrase and keys), your profile, the settings for sharing your follow lists, the list of your devices, and the diagnostic logs; your other devices then copy your follows, messages and posts back at the next device sync. Data already sent to other devices or servers is not deleted from them.

## Data you publish

Your profile visibility controls who receives your content:

- Public: your profile (display name, bio, avatar), posts, replies, media, likes and reposts are available to any user who requests them, from your devices, from devices that hold a copy, and from discovery servers where you are registered.
- Listed: your profile is available to anyone and can be listed by discovery servers. Posts are sent only to followers you approved.
- Private: posts are sent only to users who follow you and whom you follow. Discovery servers do not list you.

The lists of accounts you follow and of your followers are shared with the users who can receive your posts, unless you turn sharing off in Preferences. The list of your linked devices (their network identifiers) is signed with your identity and shared with other users so that they can connect to your devices.

Media files (images and other attachments, also those of Listed or Private posts and of direct messages) are served by your device to any device that requests them by their content identifier, which is part of the post or message. When your device loads a picture or another file of someone else, it connects to a device of its author, which receives your IP address and learns that your device asked for the file. Pictures load without a tap unless you choose otherwise in Preferences.

When none of your devices is reachable and your profile is Public, devices of your followers can send your Public profile, posts and post deletions to other users who follow you. Your device does the same for Public users you follow, if your own profile is Public and you share your follow list.

When you delete a post or undo a like or repost, the app sends a signed deletion notice. Servers running Proscenium delete the content when they receive the notice, and so do devices, unless their user turned on "Keep posts their authors delete" in Preferences: such a device keeps its copy of a deleted post, shows it as deleted, and does not send it to others. A device that runs modified software can ignore the notice. Copies saved by other means, such as screenshots, are not affected.

## Direct messages

Messages are sent over encrypted connections (QUIC with TLS 1.3) between your device and the recipient's devices, either directly or through a relay server that forwards the encrypted traffic and cannot read it. Messages are stored on the sender's and the recipient's devices. Deleting a conversation deletes it from all your devices, and they keep a record of which other user it was with and up to when it was deleted; the other user keeps their copy. While the recipient's devices are offline, a message is kept in the outbox on your device. We do not receive or store messages.

## Calls and stages

Call and stage audio is sent over encrypted connections between the participants' devices, either directly or through relay servers. The app does not record audio. In a stage, all participants receive the speakers' audio, the chat messages and the reactions, and see which identities are present.

## Network services

To connect devices, the app uses these services:

- Relay servers operated by number 0 (n0.computer), the developer of the iroh networking library used by the app. Your device keeps a connection to a relay server. The relay server receives your IP address and your device's network identifier, and forwards encrypted traffic when a direct connection is not possible.
- Address lookup operated by number 0. The app publishes a signed record with your device's network identifier and relay server address to number 0's DNS server, and queries that server to find other devices.
- Mainline DHT, off by default. When you turn it on in Preferences, the app also publishes that record to the public BitTorrent DHT, where anyone can read it.
- Local network discovery, off by default. When you turn it on in Preferences, the app announces your device's network identifier to other devices on your local network (mDNS).
- Update check, in the desktop app only. Shortly after it starts and then once a day, the app asks GitHub (api.github.com) for the version of the latest release, to tell you when a newer one is out. GitHub receives your IP address and the name of the app, and nothing about your identity. You can turn this off in Preferences ("Check for updates"). The Android app does not do this; Google Play updates it.
- Router port mapping. The app asks your router (UPnP, NAT-PMP or PCP) to forward a port to your device, so that other devices can connect directly.

Every device your device connects to receives your IP address.

## Discovery servers

Registration with a discovery server is optional, possible for Public and Listed profiles, and can be undone on the Servers page. The setup screen offers registration with discovery.identia.app, which we operate; the option is switched on for Public and Listed profiles and can be switched off before you continue. When you register, the server stores:

- your public key, the time of registration and the time of your last request;
- your profile: display name, bio, avatar and visibility;
- the network identifiers of your devices;
- for a Public profile: your posts, replies, likes and reposts, which the server indexes for search, trending topics and its feed, and the pictures, videos and sounds attached to those posts.

The server makes this data available to anyone who uses its interface, and shows it on web pages that anyone can open without the app. To show your avatar and the media of your posts on those pages, the server downloads a copy of them from your devices and stores it. It uses your IP address to limit the request rate and does not write it to its database. When you delete a post, the server deletes the post and its copy of the post's media. When you unregister, the server deletes your profile, device identifiers, posts, likes and reposts, and its copies of your avatar and media. It keeps your public key and the timestamps for 30 days to reject replayed requests, then deletes them.

When you copy a link to a post or a profile of another user, the app asks up to three of the discovery servers you added whether they show a page for it, so each server asked receives your IP address and learns which post or profile the link is for. If you chose a server for links on the Servers page, the app asks that server first and the others only if it does not show the page. For your own posts and profile the app asks no server.

If you report a post or a user, with Report in the Android app or through the report form of the server, the server stores the report: the public key of the reported user, the id of the reported post and the reason you chose. A report holds nothing you wrote and nothing about you: no name, no key and no address. Reports are read only by us, are not published and do not reach the reported user. The server receives your IP address with the request and does not store it. A report from the app goes to the discovery server you chose for links, or else to the first server you added, or, if you added none, to discovery.identia.app; the app does not offer Report while your profile is Private and you have added no server. We keep a report until it is handled and for as long as we need it as a record of what we did.

Discovery servers operated by others follow the policies of their operators.

## Android permissions

- Camera: scans QR codes for linking devices and following users, only while the scanner is open. Images are not stored or sent.
- Microphone: sends your voice in calls and while you speak in a stage, only during the call or stage.
- Notifications: the app shows notifications for direct messages and mentions. No push notification service is used.
- Foreground service: keeps the app connected after you leave it, so that messages, mentions and posts arrive, which other devices send to yours directly. Android shows a notification while it runs. You can turn it off in Preferences ("Keep running in the background").
- Network access and network state: connects to other devices and detects network changes.

Media you attach is read from the files you select.

## Children

Proscenium is not directed at children under 13, and users must be at least 13 years old. If you believe a child under 13 registered with discovery.identia.app, contact us and we will delete the registration.

## Security

Keys are stored in the app's private storage. Content is signed with your identity key, and connections between devices are encrypted. No method of storage or transmission is completely secure.

## Your choices

- Choose your profile visibility and approve or deny follow requests.
- Turn sharing of your follow lists, the Mainline DHT and local network discovery on or off in Preferences.
- Choose in Preferences whether pictures load by themselves: always, only those of people you follow, or never. A picture that is held back loads when you tap Load. Profile pictures and pictures your device already holds are always shown.
- Unregister from a discovery server on the Servers page.
- Block or mute users. When you block a user, or later from the list of blocked users, you can also delete from your device their posts, the media of those posts, their likes and their profile picture. Unfollowing a user deletes their posts and the media of those posts from your device.
- Remove a linked device in Preferences.
- Delete the data of a device in Preferences, or uninstall the app to delete everything on that device.

## Requests

We hold your data only if you registered with discovery.identia.app. You can delete that data by unregistering. For other requests concerning that server, contact [CONTACT EMAIL].

## Changes

When this policy changes, we publish the new version with a new date.

## Contact

[CONTACT EMAIL]

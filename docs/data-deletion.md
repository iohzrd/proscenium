# Deleting Your Data

Last updated: 2026-12-13

Proscenium has no central account. Your identity is a key pair on your devices, and your data is in three places: on your own devices, on the discovery servers you registered with, and on the devices of people who received your content. This page describes how to delete each. Contact: [CONTACT EMAIL].

## On your devices

- Delete one post: use Delete on the post. Your other devices and the devices that have the post are asked to delete it too.
- Delete the content of a device: Preferences, "Delete all data". With several accounts on the device, this applies to the account in use. This deletes the posts, messages, follows, downloaded media and settings stored on that device. It keeps your identity (recovery phrase and keys), your profile and the list of your devices, and your other devices copy your follows, messages and posts back at their next sync.
- Delete one account of a device that holds several: Preferences, Accounts. Switch to another account, then use Remove on the one to delete. This deletes its identity keys and everything it stored on that device.
- Delete everything, with the identity: on Android, uninstall the app, which deletes all it stored. On a computer, remove the app and delete its data folder, `com.proscenium.app`, in `~/.local/share` on Linux, `~/Library/Application Support` on macOS and `%APPDATA%` on Windows.

Your recovery phrase is the only copy of your identity outside your devices. Once every device is erased and the phrase is discarded, the identity cannot be restored.

## On the discovery server

If you registered with discovery.identia.app, the server stores your public key, your profile with a copy of your avatar, the network identifiers of your devices and, for a Public profile, your posts, replies, likes and reposts and a copy of the pictures, videos and sounds attached to your posts.

- In the app: open the Servers page and unregister. The server deletes your profile, device identifiers, posts, likes and reposts at once and stops showing your avatar and media; it deletes its copies of them shortly after, normally within a minute. It keeps your public key and the times of your requests for 30 days, to reject replayed requests, then deletes them.
- Deleting a post in the app also deletes it from the server, with the server's copy of its media, when the server receives the deletion from one of your devices.
- Changing your profile to Private has the same effect: the server removes the registration.
- Without the app: a registration that no device of yours has refreshed for some time expires, and the server deletes its data in the same way. You can also write to [CONTACT EMAIL] with your public key and ask for the registration to be removed.

Discovery servers operated by others follow the policies of their operators; unregistering in the app works the same way for them.

## On other people's devices

Content you published was sent to the devices of the people who could see it. When you delete a post, those devices are asked to delete it as well, but we do not control them: a device that is offline receives the request later, and a device can be set to keep posts that their authors delete. We cannot delete content from devices we do not operate.

## Reports

A report you sent, from the Android app or through the report form, holds the reported user's public key, the id of the reported post and the reason, and nothing about you, so there is nothing of yours in it to delete. We keep reports until they are handled and for as long as we need them as a record of what we did.

-- Argon2id(md5(password)) from now on; bcrypt hashes from before are replaced at each user's next login.
ALTER TABLE users RENAME COLUMN password_bcrypt TO password_hash;

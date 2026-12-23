#!/bin/sh
# Run in a new private temporary directory. Only the leaf key enters the fixture.
set -eu
umask 077
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1 \
    -subj /CN=YuzurihaFixture -addext basicConstraints=critical,CA:TRUE \
    -keyout ca.key -out ca.pem
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj /CN=localhost -keyout server.key -out leaf.csr
printf '%s\n' 'basicConstraints=critical,CA:FALSE' 'subjectAltName=IP:127.0.0.1' 'extendedKeyUsage=serverAuth' >leaf.ext
openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -set_serial 1 -days 1 \
    -extfile leaf.ext -outform DER -out server.der
openssl x509 -in ca.pem -outform DER -out ca.der
openssl pkcs8 -topk8 -nocrypt -in server.key -outform DER -out key.der

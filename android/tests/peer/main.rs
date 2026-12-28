#![allow(dead_code)]
// Local emulator integration peer. No desktop capture, input injection or outbound matching.
#[path = "../../../rust/src/identity.rs"]
mod identity;
#[path = "../../../rust/src/proto.rs"]
mod proto;
#[path = "../../../rust/src/tls.rs"]
mod tls;
mod win {
    pub fn dpapi_unprotect(_: &[u8]) -> Option<Vec<u8>> {
        None
    }
    pub fn dpapi_protect(_: &[u8]) -> Option<Vec<u8>> {
        None
    }
}
mod media {
    pub fn install_crash_log(_: &std::path::Path) {}
}
use proto::*;
use std::{
    io::BufRead,
    net::{TcpListener, TcpStream},
    sync::Arc,
    time::Duration,
};
use tls::*;
fn main() {
    let id = identity::Identity::ephemeral().unwrap();
    let invitation = id.invitation(&["127.0.0.1".parse().unwrap()]);
    let keys = TlsIdentity {
        cert: id.cert_der,
        key: id.key_der,
    };
    let args = std::env::args().collect::<Vec<_>>();
    if matches!(args[1].as_str(),"receive"|"binding"|"typing") {
        let mut input = std::io::stdin().lock().lines();
        let binding = args[1] == "binding";
        for round in 0..if binding { 3 } else { 1 } {
            let code = input.next().unwrap().unwrap();
            let pin = input.next().unwrap().unwrap();
            let sock = TcpStream::connect("127.0.0.1:46550").unwrap();
            let ch = Channel::connect(sock, &keys, PinMode::Identity(code)).unwrap();
            ch.send(&[VERSION.to_le_bytes().as_slice(), pin.as_bytes()].concat());
            let grant = ch.read_u8().unwrap();
            println!("grant={grant}");
            if grant == 0 {
                return;
            }
            ch.write_u8(1);
            let (kind, info) = recv_msg(&ch).unwrap();
            assert_eq!(kind, H_INFO);
            println!(
                "size={}x{}",
                u32::from_le_bytes(info[..4].try_into().unwrap()),
                u32::from_le_bytes(info[4..8].try_into().unwrap())
            );
            let mut n = 0;
            while let Ok((kind, data)) = recv_msg(&ch) {
                if kind == H_VIDEO {
                    if n == 0 {
                        assert!(data[8..]
                            .windows(4)
                            .any(|v| v[..3] == [0, 0, 1] && v[3] & 31 == 5));
                        println!("IDR ok");
                    }
                    n += 1;
                    if n == 6 {
                        println!("video ok");
                        break;
                    }
                }
            }
            assert!(n >= 6);
            if args[1]=="typing" {
                let tx=Arc::new(ch);
                let rx=tx.clone();
                std::thread::spawn(move || while recv_msg(&rx).is_ok() {});
                for action in input.by_ref() {
                    let send=|kind,x|send_msg(&tx,C_CMD,&encode_input_batch(&[InputEvent::new(kind,x,0,0)]));
                    match action.unwrap().as_str(){
                        "sample"=>for u in "a中😀b".encode_utf16(){send(EventKind::Text,u as i32);},
                        "edit"=>for k in [37,8,46]{send(EventKind::KeyDown,k);send(EventKind::KeyUp,k);},
                        "replace"=>{
                            for k in [17,65]{send(EventKind::KeyDown,k);}
                            for k in [65,17]{send(EventKind::KeyUp,k);}
                            send(EventKind::Text,90);
                        }
                        _=>return,
                    }
                    println!("sent");
                }
                return;
            }
            if binding && round == 1 {
                while recv_msg(&ch).is_ok() {}
                println!("revoked");
            }
        }
        return;
    }
    let l = TcpListener::bind("127.0.0.1:46551").unwrap();
    println!("{invitation}");
    let pin = identity::random_pin();
    println!("{pin}");
    let ch = Arc::new(Channel::accept(l.accept().unwrap().0, &keys).unwrap());
    let hello = ch.read_exact(12).unwrap();
    assert!(hello[..4] == VERSION.to_le_bytes() && hello[4..] == *pin.as_bytes());
    ch.write_u8(if args[1] == "watch" { 1 } else { 2 });
    let _ = ch.read_u8().unwrap();
    let info = [640i32, 360, 60, 4000000]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<_>>();
    send_msg(&ch, H_INFO, &info);
    println!("connected");
    let tx = ch.clone();
    let data = std::fs::read(&args[2]).unwrap();
    let mut count = 0;
    let end = data
        .windows(4)
        .position(|v| {
            if v[..3] == [0, 0, 1] && matches!(v[3] & 31, 1 | 5) {
                count += 1
            }
            count == 2
        })
        .unwrap_or(data.len());
    std::thread::spawn(move || {
        for i in 0..4200i32 {
            if tx.is_closed() {
                break;
            }
            send_msg(
                &tx,
                H_VIDEO,
                &[
                    30i32.to_le_bytes().as_slice(),
                    &(i * 33).to_le_bytes(),
                    &data[..end],
                ]
                .concat(),
            );
            std::thread::sleep(Duration::from_millis(33));
        }
        tx.close()
    });
    while let Ok((kind, buf)) = recv_msg(&ch) {
        if kind==C_DESKTOP_FEATURES && buf==b"WALL1" {
            send_msg(&ch,H_DESKTOP_FEATURES,b"WIN");
            // A solid swatch distinguishable from the test video.
            for i in 0..60u8{
                let mut payload=vec![i];
                for _ in 0..3840{payload.extend_from_slice(&[124,160,92,255]);}
                send_msg(&ch,H_WALLPAPER,&payload);
                std::thread::sleep(Duration::from_millis(8));
            }
        }
        if kind == C_CMD {
            for cmd in decode_input_batch(&buf).expect("valid input batch") {
                if matches!(cmd.kind, EventKind::Text) {
                    // Count units to check editing order. Never print user text.
                    println!("Text");
                } else {
                    println!("{:?} {} {}", cmd.kind, cmd.code, cmd.y)
                }
            }
        }
        if kind == C_MOVE && buf.len() == 12 {
            let x = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
            let y = i32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
            println!("Move {} {}", x, y);
        }
        if kind == C_PING {
            send_msg(&ch, H_PING, &[buf.as_slice(), &0i32.to_le_bytes()].concat())
        }
    }
}

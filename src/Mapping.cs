using System;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;

namespace DeskLab {
    // Only mapping messages, never video. Each ticket travels inside mTLS.
    // Layout: 16-byte lookup, type, 32-byte body, 32-byte HMAC.
    internal sealed class Ticket : IDisposable {
        public const int Size=48, WireSize=81;
        readonly byte[] token;
        public readonly Guid Id;
        public Ticket(byte[] key){
            if(key.Length!=Size)throw new ArgumentException();
            token=key;
            var tag=new byte[16];
            Buffer.BlockCopy(key,0,tag,0,16);Id=new Guid(tag);
        }
        public static Ticket Create()=>new Ticket(KeyMaterial.Random(Size));
        public void Supply(System.IO.Stream target){
            target.Write(token,0,Size);
        }
        byte[] Mac(byte[] message){
            byte[] secret=new byte[32];
            Buffer.BlockCopy(token,16,secret,0,32);
            try{using(var h=new HMACSHA256(secret))return h.ComputeHash(message,0,49);}
            finally{Array.Clear(secret,0,32);}
        }
        public bool Valid(byte[] data){
            if(data.Length!=WireSize)return false;
            int diff=0;
            byte[] mac=Mac(data);
            for(int i=0;i<16;i++)diff|=token[i]^data[i];
            for(int i=0;i<32;i++)diff|=mac[i]^data[49+i];
            return diff==0;
        }
        public byte[] Packet(byte kind,byte[] body=null){
            byte[] b=new byte[WireSize];
            Buffer.BlockCopy(token,0,b,0,16);b[16]=kind;
            if(body!=null)Buffer.BlockCopy(body,0,b,17,body.Length);
            Mac(b).CopyTo(b,49);
            return b;
        }
        public static byte[] Payload(byte[] packet){
            var data=new byte[32];Buffer.BlockCopy(packet,17,data,0,32);return data;
        }
        public byte[] Describe(IPEndPoint endpoint){
            var data=new byte[32];var ip=endpoint.Address.GetAddressBytes();
            data[0]=(byte)ip.Length;ip.CopyTo(data,1);
            data[17]=(byte)(endpoint.Port>>8);data[18]=(byte)endpoint.Port;
            return Packet(4,data);
        }
        public static IPEndPoint ReadEndpoint(byte[] b,IPEndPoint hub){
            if(b.Length!=32||(b[0]!=4&&b[0]!=16))return null;
            var address=new byte[b[0]];
            Buffer.BlockCopy(b,1,address,0,address.Length);
            var ip=new IPAddress(address);
            int port=b[17]*256+b[18];
            if(ip.AddressFamily!=hub.AddressFamily||port<1024||ip.IsIPv4MappedToIPv6)return null;
            if(IPAddress.IsLoopback(hub.Address))return IPAddress.IsLoopback(ip)?new IPEndPoint(ip,port):null;
            if(IPAddress.IsLoopback(ip)||ip.IsIPv6Multicast||ip.IsIPv6LinkLocal||ip.Equals(IPAddress.IPv6Any))return null;
            if(address.Length==4&&(address[0]==0||address[0]>=224||(address[0]==169&&address[1]==254)))return null;
            if(!DiscoveryScope.Private(hub.Address)&&DiscoveryScope.Private(ip))return null;
            var result=new IPEndPoint(ip,port);
            return result.Equals(hub)?null:result;
        }
        public void Dispose(){Array.Clear(token,0,token.Length);}
    }
    internal static class DiscoveryScope {
        public static bool Private(IPAddress ip){
            if(ip.IsIPv4MappedToIPv6)ip=ip.MapToIPv4();
            if(IPAddress.IsLoopback(ip))return true;
            var b=ip.GetAddressBytes();
            if(b.Length==16)return (b[0]&254)==252||ip.IsIPv6LinkLocal;
            return b[0]==10||(b[0]==172&&b[1]>=16&&b[1]<=31)||(b[0]==192&&b[1]==168);
        }
    }
}
